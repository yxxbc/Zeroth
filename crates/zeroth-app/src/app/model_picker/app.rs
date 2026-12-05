//! The [`App`] side of the `model_picker` overlay. The pure state and its
//! helpers live in [`super::model`].

use super::model::*;
use crate::app::*;

impl App {
    /// Open the inline `/model` picker, marking `active_id` as the current
    /// model. The list starts empty in the [`ModelLoad::Loading`] state; the
    /// boundary's fetch fills it via [`set_models`]. Abandons any `?` band /
    /// palette / file picker (they share the composer the picker takes over),
    /// but stays in [`View::Conversation`] — the picker is inline, not an
    /// overlay. See `docs/providers/llm.md`.
    ///
    /// [`set_models`]: App::set_models
    pub fn open_model_picker(&mut self, active_id: impl Into<String>) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.overlays.model_picker = Some(ModelPicker {
            active_id: active_id.into(),
            ..ModelPicker::default()
        });
    }

    /// Record which provider the active model belongs to (the boundary knows it,
    /// the pure open call only has the id) so the picker's ✓ marks the exact
    /// active row in the merged multi-provider list. No-op if the picker closed.
    pub fn set_active_provider(&mut self, provider: impl Into<String>) {
        if let Some(picker) = self.overlays.model_picker.as_mut() {
            picker.active_provider = provider.into();
        }
    }

    /// Dismiss the inline `/model` picker (Esc/Ctrl+C, or right after a
    /// selection): the composer returns. No view change — it was never an
    /// overlay.
    pub fn close_model_picker(&mut self) {
        self.overlays.model_picker = None;
    }

    /// Install the fetched model list into the open picker (the boundary's
    /// worker result), marking it [`ModelLoad::Ready`]. The highlight seats on
    /// the currently-active model when present, else the top — so the picker
    /// opens focused on what's in use. No-op if the picker was closed meanwhile.
    pub fn set_models(&mut self, models: Vec<ModelEntry>) {
        let Some(picker) = self.overlays.model_picker.as_mut() else {
            return;
        };
        picker.models = models;
        sort_models(&mut picker.models);
        picker.status = ModelLoad::Ready;
        picker.pending = 0;
        picker.errors.clear();
        // Seat the highlight on the active model if it's in the (unfiltered)
        // list, so the picker opens focused on the current choice.
        picker.selected = picker
            .matches()
            .iter()
            .position(|m| m.id == picker.active_id)
            .unwrap_or(0);
    }

    /// Begin a multi-provider model load: record how many provider fetches are
    /// in flight and reset to the empty `Loading` state. The boundary spawns one
    /// worker per configured provider after this; each result arrives via
    /// [`add_models`] / [`add_model_error`]. No-op if the picker closed meanwhile.
    ///
    /// [`add_models`]: App::add_models
    /// [`add_model_error`]: App::add_model_error
    pub fn begin_model_load(&mut self, pending: usize) {
        if let Some(picker) = self.overlays.model_picker.as_mut() {
            picker.models.clear();
            picker.errors.clear();
            picker.selected = 0;
            picker.pending = pending;
            picker.status = ModelLoad::Loading;
        }
    }

    /// Merge one provider's fetched models into the open picker: append, re-sort
    /// by provider then id, drop exact `(provider, id)` dupes, and mark one
    /// outstanding fetch done. The list appears as soon as the first provider
    /// lands (status → `Ready`) and grows as the rest arrive. The highlight rides
    /// the same model across the merge, unless the user hasn't touched the picker
    /// yet — then it re-seats on the active model once its provider loads. No-op
    /// if the picker closed meanwhile. See `docs/providers/llm.md`.
    pub fn add_models(&mut self, models: Vec<ModelEntry>) {
        let Some(picker) = self.overlays.model_picker.as_mut() else {
            return;
        };
        picker.pending = picker.pending.saturating_sub(1);
        // An untouched picker (no search, highlight at the top) re-seats on the
        // active model when its provider lands; once the user navigates or
        // filters, the current highlight is preserved across the merge instead.
        let untouched = picker.query.is_empty() && picker.selected == 0;
        let keep = picker
            .highlighted()
            .map(|m| (m.provider.clone(), m.id.clone()));
        picker.models.extend(models);
        sort_models(&mut picker.models);
        picker.recompute_status();
        picker.selected = if untouched {
            picker
                .matches()
                .iter()
                .position(|m| m.id == picker.active_id)
                .unwrap_or(0)
        } else {
            let clamped = picker
                .selected
                .min(picker.matches().len().saturating_sub(1));
            keep.and_then(|(p, i)| {
                picker
                    .matches()
                    .iter()
                    .position(|m| m.provider == p && m.id == i)
            })
            .unwrap_or(clamped)
        };
    }

    /// Record that one provider's model fetch failed: keep the reason (shown as a
    /// `⚠ … unavailable` note beside a partial list, or a red row when every
    /// provider fails) and mark the fetch done. No-op if the picker closed. See
    /// `docs/providers/llm.md`.
    pub fn add_model_error(&mut self, provider: impl Into<String>, message: impl Into<String>) {
        let Some(picker) = self.overlays.model_picker.as_mut() else {
            return;
        };
        picker.pending = picker.pending.saturating_sub(1);
        picker.errors.push(ModelFetchError {
            provider: provider.into(),
            message: message.into(),
        });
        picker.recompute_status();
        let last = picker.matches().len().saturating_sub(1);
        picker.selected = picker.selected.min(last);
    }

    /// Record that the model fetch failed — the picker shows `message` in red.
    /// No-op if the picker was closed meanwhile.
    pub fn set_models_error(&mut self, message: impl Into<String>) {
        if let Some(picker) = self.overlays.model_picker.as_mut() {
            picker.status = ModelLoad::Error(message.into());
            picker.selected = 0;
        }
    }

    /// Record that no provider is configured yet — the picker shows a `/login`
    /// hint in place of a model list (the boundary skips the fetch entirely, so
    /// the user isn't offered models they have no key for). No-op if the picker
    /// was closed meanwhile. See `docs/providers/llm.md`.
    pub fn set_models_needs_login(&mut self) {
        if let Some(picker) = self.overlays.model_picker.as_mut() {
            picker.status = ModelLoad::NeedsLogin;
            picker.models.clear();
            picker.errors.clear();
            picker.pending = 0;
            picker.selected = 0;
        }
    }

    /// Extend the picker's type-to-search with a bracketed paste — the
    /// `/login` provider step's and the `/resume` picker's handler, with one
    /// divergence: it appends **flush**, no space separator. A model filter
    /// matches one id (`openai/gpt-4o-mini`), so pasting the tail of a
    /// half-typed id has to complete the token rather than start a new word.
    /// Whitespace runs (a copied id's trailing newline, a multi-line
    /// selection) still flatten to single spaces so no control character
    /// reaches the one-line filter, an all-blank paste is a no-op, and the
    /// highlight re-seats at the top of the narrowed list. A model id is copied from a
    /// provider's dashboard far more often than it is typed, and the paste
    /// used to be dropped on the floor to keep it out of the composer draft
    /// underneath — routing it here keeps that draft untouched *and* makes
    /// the key work. No-op if the picker was closed meanwhile. See
    /// `docs/providers/llm.md`.
    pub fn paste_into_model_filter(&mut self, pasted: &str) {
        let flat = pasted.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.is_empty() {
            return;
        }
        let Some(picker) = self.overlays.model_picker.as_mut() else {
            return;
        };
        picker.query.push_str(&flat);
        picker.selected = 0;
    }

    /// Keys while the inline `/model` picker is open. Mirrors the `/resume`
    /// picker's grammar: ↑/↓ move (wrapping at the ends), PageUp/PageDown jump
    /// by [`MODEL_PAGE`] (clamped), Home/End to the ends, Enter selects the
    /// highlighted model, Esc clears a non-empty search before it closes,
    /// Backspace pops, Ctrl+C closes, and any plain printable character types
    /// into the search. Owns **every** key while open (routed at the top of
    /// [`on_key`]).
    ///
    /// [`on_key`]: App::on_key
    pub(crate) fn on_key_model_picker(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C closes the picker (never quits — the composer-clear/quit rules
        // don't apply while the picker owns the keys), like the /resume picker.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_model_picker();
            return Action::CloseModelPicker;
        }
        let Some(picker) = self.overlays.model_picker.as_mut() else {
            return Action::None;
        };
        let len = picker.matches().len();
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Up => picker.selected = wrap_step(picker.selected, len, -1),
            KeyCode::Down => picker.selected = wrap_step(picker.selected, len, 1),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(MODEL_PAGE),
            KeyCode::PageDown => picker.selected = (picker.selected + MODEL_PAGE).min(last),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = last,
            KeyCode::Enter => {
                if let Some(model) = picker.matches().get(picker.selected) {
                    let action = Action::SelectModel {
                        provider: model.provider.clone(),
                        id: model.id.clone(),
                        reasoning: model.reasoning.clone(),
                        vision: model.vision,
                        context: model.context,
                        max_output: model.max_output,
                        service_tiers: model.service_tiers.clone(),
                    };
                    self.close_model_picker();
                    return action;
                }
            }
            KeyCode::Esc => {
                if picker.query.is_empty() {
                    self.close_model_picker();
                    return Action::CloseModelPicker;
                }
                picker.query.clear();
                picker.selected = 0;
            }
            KeyCode::Backspace => {
                picker.query.pop();
                picker.selected = 0;
            }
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
}
