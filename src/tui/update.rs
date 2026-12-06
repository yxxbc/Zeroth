//! The daily release check where it touches the outside world
//! (`docs/ops/update.md`): issuing the request, drawing the card under the
//! banner, and remembering the day. The pure `update` module supplies the
//! policy; this half supplies the clock, the filesystem and the worker
//! thread. Four rules hold:
//!
//! - **Inactive means silent.** Without a config home, with an environment
//!   that opts out (`ZEROTH_UPDATE_CHECK=0`), or with the user's stored
//!   `false`, `update_check_active()` is false and [`Session::update_tick`]
//!   neither reads a file nor spawns a worker. The same environment switch
//!   also greys out the `/settings` row
//!   (`config::update_check_forbidden_by_env`).
//! - **At most one request per day**, successful or not: the day is recorded
//!   when the worker starts, so a dead network or a repository without a
//!   release costs one attempt per day per install and shows the user
//!   nothing.
//! - **Not before the first frame, and never mid-reply.** A result that
//!   arrives while a turn is streaming waits in `update_notice_pending`
//!   until the first idle loop bottom
//!   ([`Session::flush_pending_update_notice`]), so the card cannot cut into
//!   model output.
//! - **Only the loop writes; the worker reports.** The thread sends back the
//!   version it saw, and [`Session::on_update_result`] persists it, so
//!   `update.json` has a single writer.

use std::path::PathBuf;

use ratatui::text::Line;

use zeroth::ui;
use zeroth::update::{self, UpdateChannel};

use super::workers::spawn_update_check;
use super::{Session, config, host};

/// The channel to check, unless this binary was unpacked by a package
/// manager — those installs must stay on the package manager's channel.
fn notice_channel() -> Option<UpdateChannel> {
    let configured = config::update_channel().ok()?;
    if configured != UpdateChannel::Latest && packaged_install() {
        return Some(UpdateChannel::Latest);
    }
    Some(configured)
}

/// Whether the running executable belongs to a package manager's tree.
fn packaged_install() -> bool {
    std::env::current_exe()
        .ok()
        .is_some_and(|exe| update::package_manager(&exe).is_some())
}

/// The version worth announcing today, if any: the file's own due check,
/// narrowed to versions this channel accepts.
fn notice_due(file: &update::UpdateFile, channel: UpdateChannel, today: &str) -> Option<String> {
    update::notice_due(file, env!("CARGO_PKG_VERSION"), today)
        .filter(|version| channel.accepts_version(version))
}

/// The channel and its cache file together; either missing means this
/// install has nowhere to keep the check's state.
fn notice_target() -> Option<(UpdateChannel, PathBuf)> {
    let channel = notice_channel()?;
    Some((channel, config::update_cache_path(channel)?))
}

impl Session<'_> {
    /// Kick off today's check once, after the first frame has been queued.
    pub(crate) fn start_update_check(&mut self) {
        self.update_tick();
    }

    /// A turn began and the UTC day may have rolled. The usual path costs a
    /// date read and a string compare; it also keeps a failing request to
    /// one attempt per session.
    pub(crate) fn update_day_check(&mut self) {
        if self.screen.is_headless() || !self.conversation.app.settings().update_check_active() {
            return;
        }
        if self.update_attempted.as_deref() == Some(host::utc_day().as_str()) {
            return;
        }
        self.update_tick();
    }

    /// The `/settings` **Update check** row changed: store the new choice in
    /// `update.json`, then take today's step if it was just enabled.
    pub(crate) fn apply_update_setting(&mut self) {
        let enabled = self.conversation.app.settings().update_check;
        config::update_update_file(config::update_json_path().as_deref(), |file| {
            file.enabled = enabled;
        });
        self.update_tick();
    }

    /// The worker reported the newest release: save it, and queue it for
    /// display if it beats this build and was not shown today. Shown at once
    /// when idle, otherwise at the next idle loop bottom.
    pub(crate) fn on_update_result(&mut self, latest: &str) {
        let Some((channel, path)) = notice_target() else {
            return;
        };
        if !channel.accepts_version(latest) {
            return;
        }
        let today = host::utc_day();
        let file = config::update_update_file(Some(&path), |file| {
            file.record_check(&today, Some(latest));
        });
        if let Some(newer) = notice_due(&file, channel, &today) {
            self.update_notice_pending = Some(newer);
            self.flush_pending_update_notice();
        }
    }

    /// Show a queued card once nothing streams and commits are permitted
    /// (invariant 4). Called from `on_update_result` and from the loop
    /// bottom, so a card held back by a running turn appears right after it.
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
        let Some((channel, path)) = notice_target() else {
            return;
        };
        // Check the file again: the day may have rolled, or another launch
        // may have shown the card since this result was queued.
        let file = config::load_update_file(Some(&path));
        if notice_due(&file, channel, &today).as_deref() != Some(latest.as_str()) {
            return;
        }
        self.commit_update_notice(&latest, channel);
        config::update_update_file(Some(&path), |file| {
            file.record_notice(&today);
        });
        self.frame.schedule_frame();
    }

    /// The single route into a check: announce a known newer release (once a
    /// day), then start today's request if none has run. The launch, a
    /// turn's day rollover and the `/settings` row all come through here.
    /// Does nothing when the check is inactive, so callers need no guard.
    fn update_tick(&mut self) {
        if !self.conversation.app.settings().update_check_active() {
            return;
        }
        let Some((channel, path)) = notice_target() else {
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
        // Recorded before the spawn rather than after an answer: "we tried
        // today" is what bounds a request that never completes.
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

    /// Paint the card into scrollback chrome: wrapped to the terminal
    /// (`ui::update_notice_lines`) and followed by a blank spacer, through
    /// the same queue as the banner. It is chrome, never `history`, so a
    /// purge/rebuild does not bring it back. The suggested command is the
    /// one that updates this install — `zeroth update`, or the package
    /// manager's command when this binary lives under `node_modules`.
    fn commit_update_notice(&mut self, latest: &str, channel: UpdateChannel) {
        let width = self.screen.screen().width;
        let manager = std::env::current_exe()
            .ok()
            .and_then(|exe| update::package_manager(&exe));
        let mut command = update::update_command(manager);
        // Spell the channel out in the command: a user pasting it into a
        // different terminal will not carry this process's environment.
        let current = UpdateChannel::resolve(env!("CARGO_PKG_VERSION"), None).ok();
        let channel_matters =
            manager.is_none() && (channel != UpdateChannel::Latest || current != Some(channel));
        if channel_matters {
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
