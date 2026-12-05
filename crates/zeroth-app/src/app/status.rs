use super::*;

/// Which way the live token tally is moving, selecting the arrow glyph in the
/// status line: [`Down`] (`↓`) while the reply streams (output tokens), flipping
/// to [`Up`] (`↑`) right after a tool result (its output "uploaded" back). The
/// tally itself is cumulative and never resets when the arrow flips.
///
/// [`Down`]: TokenArrow::Down
/// [`Up`]: TokenArrow::Up
impl App {
    /// Count a just-submitted user message into the live tally as **uploaded
    /// input** — the tokens grow and the arrow points `↑` (like a tool result
    /// folded back in, the reverse of streaming output). Called right after
    /// [`begin_stream`] with the turn's prompt, so the status shows
    /// `↑ N tokens` while the model spins up before its first chunk (the first
    /// [`push_chunk`] flips the arrow back to `↓`). The tally is **added to**,
    /// never reset (see `docs/ui/status-indicator.md`). No-op when no turn is in
    /// flight.
    ///
    /// [`begin_stream`]: App::begin_stream
    /// [`push_chunk`]: App::push_chunk
    pub fn count_user_input(&mut self, text: &str) {
        if let Some(status) = self.turn.status.as_mut() {
            status.tokens += count_tokens(text);
            status.arrow = TokenArrow::Up;
        }
    }
    /// Count a streamed reasoning delta into the live token tally (arrow down —
    /// it is model output, streaming) **without** touching the reply buffer.
    /// This is what keeps the count ticking while the status line shows
    /// `Thinking for Ns`. No-op when no turn is in flight.
    ///
    /// When a thinking phase is **open** ([`begin_reasoning`]) the delta also
    /// lands in its buffer, so the strip's live block shows the model thinking
    /// and the phase can settle into a `Thought for …` cell. With the
    /// display off no phase is ever opened, so this only counts — the
    /// pre-feature behaviour, unchanged. See `docs/ui/thinking-stream.md`.
    ///
    /// [`begin_reasoning`]: App::begin_reasoning
    pub fn push_thinking(&mut self, chunk: &str) {
        if let Some(buf) = self.reasoning.as_mut() {
            zeroth_model::types::append_thinking(buf, chunk);
        }
        let tokens = count_tokens(chunk);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(tokens);
        if let Some(status) = self.turn.status.as_mut() {
            status.tokens += tokens;
            status.arrow = TokenArrow::Down;
            // Reasoning is content too — the retrying request recovered.
            status.recovered();
        }
    }
    /// Count a streamed tool-call generation delta (the model emitting a tool
    /// call's `name`/`arguments` fragments) into the live token tally (arrow
    /// down — it is model output, streaming) **without** touching the reply
    /// buffer: the fragment is opaque JSON, never rendered. This keeps the
    /// status count ticking while the model *generates* a tool call, exactly
    /// like reasoning ticks it while the model thinks (see
    /// `docs/ui/status-indicator.md`). No-op when no turn is in flight.
    pub fn push_tool_call_progress(&mut self, chunk: &str) {
        if let Some(status) = self.turn.status.as_mut() {
            status.tokens += count_tokens(chunk);
            status.arrow = TokenArrow::Down;
            // Generating the call is content too — a retrying request recovered.
            status.recovered();
        }
    }
    /// Fold one streamed piece of a call the model is **generating**
    /// ([`zeroth_kernel::stream::StreamEvent::ToolCallDelta`]): count it into the
    /// tally exactly as [`push_tool_call_progress`](App::push_tool_call_progress)
    /// does, and fold it into the round's drafts so a `write` previews as its
    /// content arrives (`docs/ui/write-streaming.md`). Returns whether the piece
    /// **opened a previewed call** — the boundary's cue to flush the
    /// streaming text before the cell goes up (*flush before you
    /// interleave*). No draft outside a reply, nor in a `/compact` turn,
    /// whose backend carries no tools.
    pub fn push_tool_call_fragment(
        &mut self,
        fragment: &zeroth_kernel::stream::ToolCallFragment,
    ) -> bool {
        self.push_tool_call_progress(&fragment.tally_text());
        if self.turn.streaming.is_none() || self.is_compacting() {
            return false;
        }
        self.turn.tool_drafts.push(fragment)
    }

    /// The calls the model is still generating this round, and the previewed
    /// ones the announced batch took over (`docs/ui/write-streaming.md`).
    #[must_use]
    pub fn tool_drafts(&self) -> &ToolDrafts {
        &self.turn.tool_drafts
    }

    /// Fold one provider usage report (the round's final `usage` frame,
    /// [`zeroth_kernel::stream::StreamEvent::Usage`]) into the turn: accumulate the
    /// billed total and its cached share, and **snap the live tally to the
    /// accumulated real number** — replacing the estimate ticked so far,
    /// which never saw the system prompt or the re-sent context. Later
    /// estimates (the next round's stream) tick on top of the snapped base,
    /// and that round's own usage frame snaps again — so the tally is always
    /// "everything billed so far, plus the current round's live estimate".
    /// No-op when no turn is in flight. See `docs/providers/prompt-caching.md`.
    pub fn apply_usage(&mut self, usage: &zeroth_kernel::stream::TokenUsage) {
        if self.turn.status.is_none() {
            return;
        }
        // One frame ends one round: this is where the round's `Thought for
        // …` cells trade their token estimate for the provider's own
        // `reasoning_tokens` (docs/ui/thinking-stream.md).
        self.snap_round_reasoning(usage.reasoning);
        // The `/context` page's Last request and Since launch rows
        // (docs/architecture/context-usage.md).
        self.context.last_usage = Some(*usage);
        self.usage_since_launch.record(usage);
        self.turn_usage_tokens += usize::try_from(usage.total()).unwrap_or(usize::MAX);
        self.turn_usage_cached += usize::try_from(usage.cached).unwrap_or(usize::MAX);
        self.turn_usage_cache_write += usize::try_from(usage.cache_write).unwrap_or(usize::MAX);
        if let Some(status) = self.turn.status.as_mut() {
            status.tokens = self.turn_usage_tokens;
        }
        // The round's `input` is the provider's own count of the request's
        // whole context: the base the gauge reads from, the estimate of what
        // joins after it added on top, and — against the last report — a
        // lesson in how this provider counts (docs/architecture/token-estimate.md). A
        // compaction's request is the summarizer's, shaped unlike the
        // conversation's (no tools, the compact prompt): it measures neither.
        if !self.is_compacting() {
            let (estimate, images) = self.estimate_context();
            self.context
                .context_meter
                .measured(usage.input, estimate, images);
            let now = self.history_signature();
            self.context.context_base_at = Some(now);
            self.context.context_synced = Some(now);
            self.context.context_used = self.context.context_meter.reading(estimate);
        }
    }
    /// Record that a failed request is being retried, so the status line shows
    /// `retrying {attempt}/{max}` while the backend reconnects. The 1-based
    /// `attempt` and the ceiling `max` come straight from the backend's
    /// [`zeroth_kernel::stream::StreamEvent::Retrying`]. Cleared by the next
    /// [`push_chunk`](App::push_chunk)/[`push_thinking`](App::push_thinking) once
    /// content arrives. No-op when no turn is in flight. See `docs/providers/llm.md`.
    pub fn set_retry(&mut self, attempt: u32, max: u32) {
        if let Some(status) = self.turn.status.as_mut() {
            // A retry means the host answered (badly): any outage is over.
            status.recovered();
            status.retry = Some(RetryInfo { attempt, max });
        }
    }
    /// Record that no connection could be made to `host` and the backend is
    /// waiting for it to come back — `attempts` connection attempts have
    /// failed so far — so the status line wears `Waiting for internet…` and
    /// the `No connection to {host}` row hangs under it (`docs/providers/offline.md`).
    /// The first announcement of an outage stamps the wait's start with the
    /// turn clock's current reading; the later ones move the count on and
    /// keep it. Comes straight from the backend's
    /// [`zeroth_kernel::stream::StreamEvent::Offline`]; cleared the moment the host
    /// answers (`TurnStatus::recovered`). No-op when no turn is in flight.
    pub fn set_offline(&mut self, host: &str, attempts: u32) {
        if let Some(status) = self.turn.status.as_mut() {
            let began = status
                .offline
                .as_ref()
                .map_or(status.elapsed, |outage| outage.began);
            status.recovered();
            status.offline = Some(OfflineInfo {
                host: host.to_string(),
                attempts,
                began,
            });
        }
    }
    /// The lost-connection wait on screen, if any: inside an agent session
    /// view the **viewed agent's** (its strip is that agent's,
    /// `docs/agents/agent-view-streaming.md`), else the main turn's. What the status
    /// line's clause and the row under it are built from.
    #[must_use]
    pub fn offline(&self) -> Option<&OfflineInfo> {
        if let Some(run) = self.viewed_agent() {
            return run.offline.as_ref();
        }
        self.turn.status.as_ref()?.offline.as_ref()
    }
    /// The live turn status, if a turn is in flight.
    #[must_use]
    pub const fn status(&self) -> Option<&TurnStatus> {
        self.turn.status.as_ref()
    }
    /// Is a turn in flight (its status line should show)? True from
    /// [`begin_stream`] until the turn ends — drives the loop's per-second tick.
    ///
    /// [`begin_stream`]: App::begin_stream
    #[must_use]
    pub const fn turn_active(&self) -> bool {
        self.turn.status.is_some()
    }
    /// Write the boundary-computed times onto the live status before a draw: how
    /// long the turn has run (`elapsed` — it also drives the verb's shimmer
    /// phase), and the current thinking-phase duration (`Some` while thinking,
    /// `None` otherwise). No-op when no turn is in flight. Time is impure, so it
    /// only ever reaches the status this way.
    ///
    /// A rotating verb moves on with the clock here too: every
    /// [`VERB_ROTATION`] of `elapsed` the line wears the next [`STATUS_VERBS`]
    /// entry, its past tense riding along as the summary's verb, and the walk's
    /// cursor follows so the next turn opens one verb further on. The boundary
    /// calls this once per draw and nowhere else, so the verb it sets *is* the
    /// verb on screen — a turn that ends a few milliseconds past a rotation no
    /// frame drew still settles on the verb the user saw
    /// (`docs/ui/status-indicator.md`). The spinner tip draws here too, for the
    /// same reason (`docs/ui/tips.md`).
    pub fn set_status_times(&mut self, elapsed: Duration, thinking: Option<Duration>) {
        if let Some(status) = self.turn.status.as_mut() {
            status.elapsed = elapsed;
            status.thinking = thinking;
            if let Some(start) = status.rotates_from {
                let index = StatusVerb::rotated(start, elapsed);
                let verb = StatusVerb::at(index);
                status.verb = verb.working;
                status.done_verb = verb.done;
                self.verb_cursor = index + 1;
            }
        }
        // The tip under the line moves on the same clock — drawn the first
        // frame its slot is on screen, so the cursor moves only when a tip
        // is actually seen (docs/ui/tips.md).
        self.draw_tip(elapsed);
    }
    /// Inject the current running command's elapsed each frame (the
    /// [`set_status_times`](App::set_status_times) pattern — the clock lives at
    /// the boundary, started at the call's `ToolStart` / the `!` shell's
    /// launch). `None` when no command is running. Two readers: the running
    /// cell **displays** it — the `bash` cell's `+N lines (Ns · wait …)`
    /// clock row, the `!` shell's `⎿ Running… (Ns)` row
    /// ([`command_elapsed`](App::command_elapsed),
    /// `docs/ui/tool-streaming.md`) — and the preview delays the `(ctrl+b to run
    /// in background)` hint on it until a command has run a few seconds, so a
    /// fast command never flashes it
    /// ([`background_hint_elapsed`](App::background_hint_elapsed),
    /// `docs/tools/background.md`).
    pub fn set_command_elapsed(&mut self, elapsed: Option<Duration>) {
        self.command_elapsed = elapsed;
    }

    /// Inject the **animation frame clock** before a draw (the
    /// [`set_status_times`](App::set_status_times) pattern): time since the loop
    /// started, monotonically increasing. It is a *phase*, not a measurement —
    /// nothing displays it — so its epoch is arbitrary; what matters is that it
    /// advances with the loop's 32 ms re-arm.
    ///
    /// One clock for every blinking bullet, so a round's tool cells and its agent
    /// tree blink in unison rather than each on its own timer. Unlike the
    /// turn's `elapsed` it keeps running between turns, so a background agent's
    /// live cell animates too. See `docs/ui/tool-pulse.md`.
    pub fn set_pulse(&mut self, pulse: Duration) {
        self.pulse = pulse;
    }

    /// The current animation phase — see [`set_pulse`](App::set_pulse). Zero
    /// until the boundary injects one (the unit-test default), which simply
    /// renders every blinking bullet shown — the top of its cycle.
    #[must_use]
    pub const fn pulse(&self) -> Duration {
        self.pulse
    }
    /// The running command's elapsed **as the Ctrl+B hint's gate** — the
    /// injected [`command_elapsed`](App::command_elapsed), or `None` wherever
    /// the `(ctrl+b to run in background)` hint it delays must not show.
    /// Named for that one job: the plain getter answers what the setter set,
    /// and only this one is masked.
    ///
    /// `None` while a tool-permission prompt is open: the prompt owns
    /// every key, so Ctrl+B does nothing there — and the hint this gates would
    /// be advertising it (`docs/state/permissions.md`). Nothing is really *running*
    /// while a call waits on the user, either. The ↓ manager band and **every**
    /// composer-replacing picker (`/model`, `/login`, `/settings`, `/hooks`,
    /// `/skills`, `/mascot`, `/spinner`, `/theme`, `/donate`, `/secrets`,
    /// `/export`, `/context`, `/usage`) own every key the same way, so the
    /// running cell they keep visible above themselves stays hintless while
    /// one is open (`docs/tools/background.md`, `docs/providers/llm.md`, `docs/tools/skills.md`,
    /// `docs/ui/mascot.md`, `docs/ui/spinner.md`, `docs/ui/theme.md`, `docs/ui/donate.md`,
    /// `docs/state/secrets.md`, `docs/ui/export.md`, `docs/providers/usage.md`).
    #[must_use]
    pub fn background_hint_elapsed(&self) -> Option<Duration> {
        if self.interactions.permission.is_some()
            || self.panels.background_view.is_some()
            || self.overlays.model_picker.is_some()
            || self.overlays.key_onboarding.is_some()
            || self.menus.settings_picker.is_some()
            || self.menus.hooks_menu.is_some()
            || self.menus.skills_menu.is_some()
            || self.menus.spinner_picker.is_some()
            || self.menus.theme_picker.is_some()
            || self.menus.donate_picker.is_some()
            || self.secrets_page.is_some()
            || self.menus.export_picker.is_some()
            || self.menus.context_usage.is_some()
        {
            return None;
        }
        self.command_elapsed
    }
    /// How long the current running command has executed — exactly what
    /// [`set_command_elapsed`](App::set_command_elapsed) injected, `None` when
    /// no command is running (the boundary injects `None` at every
    /// resolution). This is what the running cell *displays*: the `bash`
    /// cell's `+N lines (Ns · wait …)` clock row — on its `⎿ Running…`
    /// row before any output — and the `!` shell's `⎿ Running… (Ns)`
    /// row (`ui::running_command_lines`, `docs/ui/tool-streaming.md`). It is the
    /// command's own clock, never the turn's — a `bash` call that starts a
    /// minute into a turn opens on `(0s)`, not on the status indicator's
    /// `60s` — and it is never masked: a picker or the ↓ band swallows
    /// Ctrl+B and so blanks the hint's gate
    /// ([`background_hint_elapsed`](App::background_hint_elapsed)), but keeps
    /// the running cell on screen above itself, still counting.
    #[must_use]
    pub const fn command_elapsed(&self) -> Option<Duration> {
        self.command_elapsed
    }
    /// Inject the streaming strip preview's row count before a draw (the
    /// [`set_status_times`] pattern): only the boundary's `ui::StreamRender`
    /// knows how many rows the preview renders — one for a normal reply, the
    /// whole forming block while a table streams — and `ui::preview_rows` /
    /// `ui::live_height` / `ui::cursor_position` must all reserve exactly what
    /// the strip draws. See `docs/ui/table-streaming.md`.
    ///
    /// [`set_status_times`]: App::set_status_times
    pub fn set_stream_preview_rows(&mut self, rows: u16) {
        self.stream_preview_rows = rows;
    }
    /// The boundary-injected streaming-preview row count (see
    /// [`set_stream_preview_rows`]; 0 until a draw injects one — consumers
    /// floor at 1, the single-row preview).
    ///
    /// [`set_stream_preview_rows`]: App::set_stream_preview_rows
    #[must_use]
    pub const fn stream_preview_rows(&self) -> u16 {
        self.stream_preview_rows
    }
}

/// The active model's reasoning state: what the `/v1/models` record said it
/// supports and the mode the user has cycled to (Ctrl+T). Lives on
/// [`App::thinking`]; the footer shows `mode.label()` beside the model name
/// and the boundary threads the mode into each request. See
/// `docs/providers/reasoning.md`.
#[derive(Debug, Clone, PartialEq, Eq)]

pub struct ThinkingState {
    /// The capability parsed from the provider's model record.
    pub support: ReasoningSupport,
    /// Explicit, supported mode. None leaves the server default in effect.
    pub mode: Option<ThinkingMode>,
}
