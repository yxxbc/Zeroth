//! The once-a-day update check at the boundary (`docs/ops/update.md`): the
//! request, the card under the banner, the recorded day — everything
//! `update` (the pure half) leaves to the side that can read a clock, touch
//! the file and spawn a thread. It keeps the
//! same four rules:
//!
//! - **Nothing happens unless the check is active.** No config home, an
//!   environment that forbids it (`ZEROTH_UPDATE_CHECK=0`), or the
//!   user's own saved `false` all resolve to `update_check_active() ==
//!   false` before [`Session::update_tick`] reads the file or spawns
//!   anything, and a forbidding environment makes the `/settings` row
//!   *unavailable* (`config::update_check_forbidden_by_env`).
//! - **One request a day, whatever happens to it.** The attempt's day is
//!   recorded at the spawn, so a dead network or a repository with no
//!   release yet costs one request per day per install and nothing the
//!   user sees.
//! - **After the first frame, never before it** — and **never inside a
//!   reply**: a result that lands while a turn streams waits in
//!   `update_notice_pending` for the first idle loop bottom
//!   ([`Session::flush_pending_update_notice`]), so the card can never
//!   interleave with the text a model is producing.
//! - **The loop writes the file; the worker only reports.** The worker
//!   sends back the version it found and [`Session::on_update_result`]
//!   records it, so `update.json` has one writer thread.

use ratatui::text::Line;

use zeroth::ui;
use zeroth::update::{self, UpdateChannel};

use super::workers::spawn_update_check;
use super::{Session, config, host};

fn notice_channel() -> Option<UpdateChannel> {
    let channel = config::update_channel().ok()?;
    // Package-managed installs must stay on their package manager's channel.
    if channel != UpdateChannel::Stable
        && std::env::current_exe()
            .ok()
            .is_some_and(|exe| update::package_manager(&exe).is_some())
    {
        return Some(UpdateChannel::Stable);
    }
    Some(channel)
}

fn notice_due(file: &update::UpdateFile, channel: UpdateChannel, today: &str) -> Option<String> {
    update::notice_due(file, env!("CARGO_PKG_VERSION"), today)
        .filter(|version| channel.accepts_version(version))
}

impl Session<'_> {
    /// Start the day's check, once per launch, after the first frame is
    /// queued.
    pub(crate) fn start_update_check(&mut self) {
        self.update_tick();
    }

    /// A turn start's day rollover: cheap on
    /// the common path (a date read and a string compare), and the bound on
    /// a failing request within one session.
    pub(crate) fn update_day_check(&mut self) {
        // A headless run has no card to show a newer release on.
        if self.screen.is_headless() || !self.conversation.app.settings().update_check_active() {
            return;
        }
        if self.update_attempted.as_deref() == Some(host::utc_day().as_str()) {
            return;
        }
        self.update_tick();
    }

    /// The `/settings` **Update check** row moved: record the choice in
    /// `update.json` and, if it was just turned on, take today's step.
    pub(crate) fn apply_update_setting(&mut self) {
        let enabled = self.conversation.app.settings().update_check;
        config::update_update_file(config::update_json_path().as_deref(), |file| {
            file.enabled = enabled;
        });
        self.update_tick();
    }

    /// The worker found the newest release: record it, and announce it if it
    /// is newer than this build and the card has not been shown today —
    /// now when the session is idle, else at the next idle loop bottom.
    pub(crate) fn on_update_result(&mut self, latest: &str) {
        let Some(channel) = notice_channel().filter(|channel| channel.accepts_version(latest))
        else {
            return;
        };
        let today = host::utc_day();
        let path = config::update_cache_path(channel);
        let file = config::update_update_file(path.as_deref(), |file| {
            file.record_check(&today, Some(latest));
        });
        if let Some(latest) = notice_due(&file, channel, &today) {
            self.update_notice_pending = Some(latest);
            self.flush_pending_update_notice();
        }
    }

    /// Commit a pending card once nothing is streaming and commits are
    /// allowed (invariant 4) — called from `on_update_result` and from the
    /// loop bottom, so a card deferred by a running turn lands right after it.
    pub(crate) fn flush_pending_update_notice(&mut self) {
        if self.update_notice_pending.is_none()
            || self.conversation.inflight.is_some()
            || self.conversation.app.is_streaming()
            || !self.commits_allowed()
        {
            return;
        }
        let Some(latest) = self.update_notice_pending.take() else {
            return;
        };
        let today = host::utc_day();
        // Re-check against the file: the day may have rolled, or the card
        // may have been shown by a launch since this result was queued.
        let Some(channel) = notice_channel() else {
            return;
        };
        let path = config::update_cache_path(channel);
        let file = config::load_update_file(path.as_deref());
        if notice_due(&file, channel, &today).as_deref() != Some(&*latest) {
            return;
        }
        self.commit_update_notice(&latest, channel);
        config::update_update_file(path.as_deref(), |file| {
            file.record_notice(&today);
        });
        self.frame.schedule_frame();
    }

    /// The one path to a check: announce a newer release the file already
    /// knows of (once a day), then spawn today's request when none has run.
    /// Every caller — the launch, a turn's day rollover, the `/settings`
    /// row — goes through here. Silent and side-effect-free when the check
    /// is not active, so the callers need no guard of their own.
    fn update_tick(&mut self) {
        if !self.conversation.app.settings().update_check_active() {
            return;
        }
        let Some(channel) = notice_channel() else {
            return;
        };
        let Some(path) = config::update_cache_path(channel) else {
            return;
        };
        let today = host::utc_day();
        let file = config::load_update_file(Some(&path));
        if let Some(latest) = notice_due(&file, channel, &today) {
            self.update_notice_pending = Some(latest);
            self.flush_pending_update_notice();
        }
        if !update::should_check(&file, &today) {
            return;
        }
        // Marked before the spawn, not after the answer: "we tried today" is
        // the bound on a request that never answers.
        config::update_update_file(Some(&path), |file| file.record_check(&today, None));
        self.update_attempted = Some(today);
        spawn_update_check(
            config::update_repo_url(),
            env!("CARGO_PKG_VERSION").to_string(),
            channel,
            config::update_api_base(),
            self.update_tx.clone(),
        );
    }

    /// Commit the card as scrollback chrome: framed and wrapped to the
    /// terminal (`ui::update_notice_lines`) over a blank spacer, through the
    /// same queue the banner rides. Chrome, never `history`; a purge rebuild
    /// does not re-emit it. Its command is the one that updates this install
    /// — `zeroth update`, or the package manager's that unpacked this
    /// binary under `node_modules`.
    fn commit_update_notice(&mut self, latest: &str, channel: UpdateChannel) {
        let width = self.screen.screen().width;
        let manager = std::env::current_exe()
            .ok()
            .and_then(|exe| update::package_manager(&exe));
        let mut command = update::update_command(manager);
        // Keep an explicit opt-in even when the user copies the command to
        // another terminal, where this process's environment is absent.
        let inferred = UpdateChannel::resolve(env!("CARGO_PKG_VERSION"), None).ok();
        if manager.is_none() && (channel != UpdateChannel::Stable || inferred != Some(channel)) {
            command = format!("{}={} {command}", update::CHANNEL_ENV, channel.name());
        }
        self.screen.insert_before(ui::update_notice_lines(
            width,
            env!("CARGO_PKG_VERSION"),
            latest,
            &config::update_repo_url(),
            &command,
        ));
        self.screen.insert_before(vec![Line::default()]);
    }
}
