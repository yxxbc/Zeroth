//! Daily release check: is a newer build available? (`docs/ops/update.md`)
//!
//! Everything here is pure: the on-disk `update.json` shape ([`UpdateFile`]),
//! version parsing and ordering ([`Version`], [`is_newer`]), the tag parsed
//! out of GitHub's `/releases/latest` redirect ([`version_from_release_url`]),
//! the once-per-day gates ([`should_check`], [`notice_due`]), repository-based
//! links ([`latest_url`], [`release_page_url`], [`installer_url`]), the
//! environment switch ([`enabled_by_env`]), the banner text ([`notice`]), and
//! the two install guards `zeroth update` consults ([`is_cargo_build_dir`],
//! plus [`package_manager`] for an npm-owned tree, whose own command the card
//! prints instead: [`update_command`]). It reads no clock, no files and no
//! network; the boundary (`tui::update`) supplies the UTC date, rewrites the
//! status file and starts the request — [`fetch_channel`] runs that request
//! on its worker thread.

use std::cmp::Ordering;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use zeroth_model::types::APP_NAME;

/// Per-user status file, `{config_home}/update.json`, kept separate like
/// `tips.json` (`docs/state/per-directory-state.md`).
pub const UPDATE_FILE_NAME: &str = "update.json";

/// Run-scoped on/off override for the check. The same grammar as every other
/// `ZEROTH_*` switch: `0`, `false`, `no` or `off` turns it off. It seeds the
/// `/settings` row and is never persisted.
pub const UPDATE_ENV: &str = "ZEROTH_UPDATE_CHECK";

/// Run-scoped replacement for [`DEFAULT_REPO_URL`] — useful for a fork or
/// the smoke suite's stand-in server (`scripts/release/release_server.py`).
pub const REPO_URL_ENV: &str = "ZEROTH_UPDATE_URL";

/// Run-scoped release channel, letting one process opt in without a rebuild.
pub const CHANNEL_ENV: &str = "ZEROTH_UPDATE_CHANNEL";

/// Optional base for the release-list API; unrelated to provider auth.
pub const API_BASE_ENV: &str = "ZEROTH_UPDATE_API_BASE";

/// The release channels a build may follow, each named after the version
/// shape it installs:
///
/// - [`Latest`](Self::Latest) — plain `X.Y.Z`, the 正式版.
/// - [`Rc`](Self::Rc) — `X.Y.Z-rc.N`, the 预览版 release candidate.
/// - [`Dev`](Self::Dev) — `X.Y.Z-dev.DATE.N`, the 开发版 between cycles.
///
/// All three take a newer stable release. `Latest` cannot opt into any
/// pre-release, and `Rc` never falls back to a dev build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    Latest,
    Rc,
    Dev,
}

impl UpdateChannel {
    /// Read a public channel name (trimmed, case-insensitive): `latest`,
    /// `rc`, `dev`. The older `stable` and `preview` spellings still work so
    /// a stale `ZEROTH_UPDATE_CHANNEL` does not fail the run.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "latest" | "stable" => Some(Self::Latest),
            "rc" | "preview" => Some(Self::Rc),
            "dev" => Some(Self::Dev),
            _ => None,
        }
    }

    /// An explicit override comes first; with none, derive the channel from
    /// the running version.
    ///
    /// # Errors
    /// The override is not `latest`, `rc` or `dev`.
    pub fn resolve(current: &str, override_value: Option<&str>) -> Result<Self, &'static str> {
        let override_value = override_value
            .map(str::trim)
            .filter(|value| !value.is_empty());
        match override_value {
            None => Ok(parse_version(current)
                .as_ref()
                .and_then(release_channel)
                .unwrap_or(Self::Latest)),
            Some(value) => {
                Self::from_name(value).ok_or("ZEROTH_UPDATE_CHANNEL must be latest, rc, or dev")
            }
        }
    }

    /// Status file for this channel. The global switch still lives in
    /// `update.json` even when another channel is selected.
    #[must_use]
    pub const fn cache_filename(self) -> &'static str {
        match self {
            Self::Latest => UPDATE_FILE_NAME,
            Self::Rc => "update-rc.json",
            Self::Dev => "update-dev.json",
        }
    }

    /// Label used in CLI diagnostics.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Latest => "latest",
            Self::Rc => "rc",
            Self::Dev => "dev",
        }
    }

    fn accepts(self, version: &Version) -> bool {
        matches!(
            (self, release_channel(version)),
            (_, Some(Self::Latest))
                | (Self::Rc | Self::Dev, Some(Self::Rc))
                | (Self::Dev, Some(Self::Dev))
        )
    }

    /// Refuse a version from another channel, even if the cache is stale.
    #[must_use]
    pub fn accepts_version(self, version: &str) -> bool {
        release_version(version).is_some_and(|version| self.accepts(&version))
    }
}

fn release_channel(version: &Version) -> Option<UpdateChannel> {
    let Some(pre) = version.pre.as_deref() else {
        return Some(UpdateChannel::Latest);
    };
    let head = pre.split('.').next().unwrap_or(pre).to_ascii_lowercase();
    match head.as_str() {
        "rc" | "alpha" | "beta" | "preview" => Some(UpdateChannel::Rc),
        "dev" | "nightly" | "canary" => Some(UpdateChannel::Dev),
        _ => None,
    }
}

/// Releases are checked in the repository Cargo.toml names, so a fork that
/// changes its manifest follows its own releases.
pub const DEFAULT_REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// The installer's filename at the repository root, and the branch that
/// serves it ([`installer_url`]).
pub const INSTALLER_FILE: &str = "install.sh";
pub const INSTALLER_BRANCH: &str = "main";

/// Short public address for this project's installer. GitHub's raw host
/// would make the command scroll off the line; the site's Worker serves the
/// same file at `zeroth.yxxbc.bid/install.sh`.
pub const INSTALLER_HOST: &str = "https://zeroth.yxxbc.bid";

/// npm package earlier builds were published under. An npm-owned install
/// still names it, as does every package manager's update command.
pub const NPM_PACKAGE: &str = "@yxxbc/zeroth";

/// A JavaScript package manager that may have installed [`NPM_PACKAGE`].
/// When one owns the unpacked binary, its own command must update it, not
/// `zeroth update`: the next install would undo a file swapped behind its
/// back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    /// The manager's name as its users type it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "Yarn",
            Self::Bun => "Bun",
        }
    }
}

/// Which package manager unpacked the executable at `exe` (the boundary's
/// `current_exe()`), or `None` for an install none of them owns. Each one
/// places the platform binary below a `node_modules` directory — nested
/// under the npm launcher, hoisted by Bun and Yarn, or inside pnpm's store —
/// so that component identifies the install. The surrounding layout then
/// picks the manager: pnpm uses `node_modules/.pnpm`, Bun keeps globals
/// below `~/.bun`, Yarn classic below `…/yarn/global/node_modules`, and any
/// other `node_modules` belongs to npm. A path is used rather than an
/// environment variable set by a launcher: it reflects how the process was
/// actually started and adds nothing to the environment every command sees.
#[must_use]
pub fn package_manager(exe: &Path) -> Option<PackageManager> {
    let segments: Vec<&std::ffi::OsStr> = exe
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    let has = |wanted: &str| segments.iter().any(|segment| *segment == wanted);
    if !has("node_modules") {
        return None;
    }
    if has(".pnpm") {
        return Some(PackageManager::Pnpm);
    }
    if has(".bun") {
        return Some(PackageManager::Bun);
    }
    let yarn_global = segments
        .windows(3)
        .any(|window| window[0] == "yarn" && window[1] == "global" && window[2] == "node_modules");
    if yarn_global {
        return Some(PackageManager::Yarn);
    }
    Some(PackageManager::Npm)
}

/// The command that updates this install: `zeroth update` normally, or the
/// owning package manager's own command installing the newest
/// [`NPM_PACKAGE`].
#[must_use]
pub fn update_command(manager: Option<PackageManager>) -> String {
    let Some(manager) = manager else {
        return format!("{} update", APP_NAME.to_ascii_lowercase());
    };
    let (binary, verb) = match manager {
        PackageManager::Npm => ("npm", "install -g"),
        PackageManager::Pnpm => ("pnpm", "add -g"),
        PackageManager::Yarn => ("yarn", "global add"),
        PackageManager::Bun => ("bun", "add -g"),
    };
    format!("{binary} {verb} {NPM_PACKAGE}@latest")
}

/// Contents of `update.json`: the switch, the last day a check ran, the
/// newest version it saw, and the last day the banner was shown.
///
/// A save writes every field — the file is user-visible status — while
/// [`Self::parse`] accepts anything, so a partial, hand-edited or corrupt
/// file falls back to the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateFile {
    /// The user's standing choice, `true` until switched off in `/settings`
    /// → Update check. [`enabled_by_env`] can override it for one run
    /// without changing the stored value.
    pub enabled: bool,
    /// UTC date (`YYYY-MM-DD`) of the last attempted check, successful or
    /// not: the promise is one request per install per day, so a failure is
    /// retried tomorrow rather than repeatedly.
    pub last_check_day: Option<String>,
    /// Newest release seen by the last successful check, stored bare
    /// (`0.2.0`, no `v`). A failed check leaves the known value in place.
    pub latest: Option<String>,
    /// UTC date the banner was last shown, so a pending update is mentioned
    /// at most once per day — neither every launch nor only once forever.
    pub notice_day: Option<String>,
}

impl Default for UpdateFile {
    fn default() -> Self {
        Self {
            enabled: true,
            last_check_day: None,
            latest: None,
            notice_day: None,
        }
    }
}

impl UpdateFile {
    /// Parse an `update.json` body leniently: empty, malformed or
    /// wrongly-typed JSON gives the defaults, costing at most one extra
    /// check.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// Pretty JSON for writing back, with every field present.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Record that a check ran on `day`, and the version it found if it
    /// succeeded. A failed check (`None`) still stamps the day — the
    /// once-a-day bound covers attempts — and keeps the last known version.
    pub fn record_check(&mut self, day: &str, latest: Option<&str>) {
        if let Some(found) = latest {
            self.latest = Some(found.to_string());
        }
        self.last_check_day = Some(day.to_string());
    }

    /// Record that the banner was shown on `day`.
    pub fn record_notice(&mut self, day: &str) {
        self.notice_day = Some(day.to_string());
    }
}

/// A release version: `major.minor.patch`, optionally followed by a
/// pre-release (`0.2.0-rc.1`). Ordering matches semver 2.0: a pre-release
/// precedes its release; numeric identifiers compare as numbers and the
/// rest as text; numeric sorts before alphanumeric; and a longer identifier
/// list follows an equal shorter one. Build metadata is dropped when
/// parsing and never affects ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let core =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (self.pre.as_deref(), other.pre.as_deref()) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(left), Some(right)) => compare_pre_release(left, right),
        }
    }
}

/// Semver ordering for two dot-separated pre-release identifier lists.
fn compare_pre_release(a: &str, b: &str) -> Ordering {
    let (left_head, left_tail) = a
        .split_once('.')
        .map_or((a, None), |(head, tail)| (head, Some(tail)));
    let (right_head, right_tail) = b
        .split_once('.')
        .map_or((b, None), |(head, tail)| (head, Some(tail)));
    let head_order = match (left_head.parse::<u64>(), right_head.parse::<u64>()) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => left_head.cmp(right_head),
    };
    if head_order != Ordering::Equal {
        return head_order;
    }
    match (left_tail, right_tail) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(left), Some(right)) => compare_pre_release(left, right),
    }
}

/// A numeric identifier: ASCII digits only, with no leading zero unless the
/// number is exactly `0`.
fn numeric_part(part: &str) -> Option<u64> {
    let bytes = part.as_bytes();
    if bytes.is_empty() || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    part.parse().ok()
}

/// Parse `X.Y.Z` or `vX.Y.Z`, with an optional `-pre` and an ignored
/// `+build` — the shapes used by release tags and Cargo.toml. Everything
/// else is `None`, and `None` never beats anything in [`is_newer`].
#[must_use]
pub fn parse_version(text: &str) -> Option<Version> {
    let bare = text.strip_prefix('v').unwrap_or(text);
    let without_build = bare.split('+').next().unwrap_or(bare);
    let (core, pre): (&str, Option<&str>) = without_build
        .split_once('-')
        .map_or((without_build, None), |(core, pre)| (core, Some(pre)));
    if let Some(pre) = pre {
        let valid = !pre.is_empty()
            && pre.split('.').all(|identifier| {
                !identifier.is_empty()
                    && identifier
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            });
        if !valid {
            return None;
        }
    }
    let mut fields = core.split('.');
    let major = numeric_part(fields.next()?)?;
    let minor = numeric_part(fields.next()?)?;
    let patch = numeric_part(fields.next()?)?;
    if fields.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        pre: pre.map(str::to_owned),
    })
}

/// As [`parse_version`], but stricter: semver also forbids numeric
/// pre-release identifiers with leading zeros and build metadata with
/// characters outside `[0-9A-Za-z-]`, so a tag such as `rc.01` is not a
/// release.
fn release_version(text: &str) -> Option<Version> {
    let version = parse_version(text)?;
    if let Some((_, build)) = text.split_once('+') {
        let valid = build.split('.').all(|piece| {
            !piece.is_empty()
                && piece
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
        if !valid {
            return None;
        }
    }
    if let Some(pre) = version.pre.as_deref() {
        for identifier in pre.split('.') {
            let numeric = identifier.bytes().all(|byte| byte.is_ascii_digit());
            if numeric && identifier.len() > 1 && identifier.starts_with('0') {
                return None;
            }
        }
    }
    Some(version)
}

/// Whether `latest` is a release newer than `current`, both parsed as
/// versions. Unparseable input on either side is never newer.
#[must_use]
pub fn is_newer(current: &str, latest: &str) -> bool {
    let (Some(current), Some(latest)) = (parse_version(current), parse_version(latest)) else {
        return false;
    };
    latest > current
}

/// Extract the version from a release URL after GitHub's `/releases/latest`
/// redirect, e.g. `…/releases/tag/v0.2.0` → `Some("0.2.0")`. A query string
/// or trailing slash is ignored.
#[must_use]
pub fn version_from_release_url(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next().unwrap_or_default();
    let (_, raw_tag) = clean.rsplit_once("/releases/tag/")?;
    let tag = raw_tag.trim_end_matches('/');
    parse_version(tag)?;
    Some(tag.strip_prefix('v').unwrap_or(tag).to_string())
}

/// Whether today's date differs from the last attempted check, i.e. the
/// once-a-day request is due. An empty `today` still compares unequal.
#[must_use]
pub fn should_check(file: &UpdateFile, today: &str) -> bool {
    file.last_check_day.as_deref() != Some(today)
}

/// The version to announce, if the newest known release is newer than
/// `current` and the banner has not already appeared on `today`.
#[must_use]
pub fn notice_due(file: &UpdateFile, current: &str, today: &str) -> Option<String> {
    let known = file.latest.as_deref()?;
    if file.notice_day.as_deref() == Some(today) {
        return None;
    }
    is_newer(current, known).then(|| known.to_string())
}

fn trimmed(repo: &str) -> &str {
    repo.trim_end_matches('/')
}

fn strip_git_suffix(repo: &str) -> &str {
    let trimmed = trimmed(repo);
    trimmed.strip_suffix(".git").unwrap_or(trimmed)
}

/// URL whose redirect names the newest release: `{repo}/releases/latest`.
#[must_use]
pub fn latest_url(repo: &str) -> String {
    format!("{}/releases/latest", trimmed(repo))
}

/// A release's own page: `{repo}/releases/tag/vX.Y.Z`.
#[must_use]
pub fn release_page_url(repo: &str, version: &str) -> String {
    let version = version.strip_prefix('v').unwrap_or(version);
    format!("{}/releases/tag/v{version}", trimmed(repo))
}

/// The repository's Atom release feed: `{repo}/releases.atom`. Every channel
/// reads this instead of GitHub's REST API, whose unauthenticated limit of 60
/// requests an hour per address a shared office or a burst of local test
/// runs can exhaust — after which the check fails for everyone behind that
/// NAT. The feed is an ordinary page: no token and no quota.
#[must_use]
pub fn releases_feed_url(repo: &str) -> String {
    format!("{}/releases.atom", trimmed(repo))
}

/// One asset of a release: `{repo}/releases/download/{tag}/{asset}` — what
/// the installer downloads and what a `HEAD` probe asks about without
/// fetching it.
#[must_use]
pub fn release_asset_url(repo: &str, tag: &str, asset: &str) -> String {
    format!("{}/releases/download/{tag}/{asset}", trimmed(repo))
}

/// Archive name a release must carry for this platform: the same stem
/// `package_dist` produces and `install.sh` downloads.
#[must_use]
pub fn release_archive(tag: &str, target: &str) -> String {
    format!("{}-{tag}-{target}.tar.gz", APP_NAME.to_ascii_lowercase())
}

/// Release tags named by an Atom feed, newest first as GitHub publishes
/// them.
///
/// Each `<entry>` carries a `<link href="…/releases/tag/vX.Y.Z">`. The scan
/// is hand-written on purpose: one field per entry does not justify an XML
/// dependency (`docs/architecture/memory.md`). Entries linking elsewhere
/// (GitHub also emits `compare/…` links) are skipped, as is a body that is
/// not the feed at all.
#[must_use]
pub fn tags_from_feed(feed: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for entry in feed.split("<entry>").skip(1) {
        let body = entry.split("</entry>").next().unwrap_or_default();
        for chunk in body.split("href=\"").skip(1) {
            let href = chunk.split('"').next().unwrap_or_default();
            let Some((_, tag)) = href.rsplit_once("/releases/tag/") else {
                continue;
            };
            let tag = tag.trim_end_matches('/');
            if parse_version(tag).is_none() {
                break;
            }
            if !tags.iter().any(|seen| seen == tag) {
                tags.push(tag.to_string());
            }
            break;
        }
    }
    tags
}

/// Tags a channel would climb to, **oldest first**: newer than `current`,
/// accepted by `channel`, and sorted so walking upward ends at the newest
/// accepted release. Latest never arrives here; it reads its one-page
/// redirect through [`fetch_latest`].
fn preview_candidates(tags: &[&str], current: &str, channel: UpdateChannel) -> Vec<String> {
    let Some(current) = parse_version(current) else {
        return Vec::new();
    };
    let mut candidates: Vec<(Version, String)> = Vec::new();
    for tag in tags {
        let bare = tag.strip_prefix('v').unwrap_or(tag);
        let Some(version) = release_version(bare) else {
            continue;
        };
        if !channel.accepts(&version) || version <= current {
            continue;
        }
        candidates.push((version, bare.to_string()));
    }
    candidates.sort_by(|(left, _), (right, _)| left.cmp(right));
    candidates.into_iter().map(|(_, bare)| bare).collect()
}

/// Where the one-line installer comes from. This project's own repository
/// uses its short public host ([`INSTALLER_HOST`]); a fork keeps GitHub's raw
/// host because it has no Worker; any other base — a stand-in server — serves
/// the file beside its releases at `{base}/install.sh`.
#[must_use]
pub fn installer_url(repo: &str) -> String {
    let base = trimmed(repo);
    let normalized = strip_git_suffix(base);
    if normalized.eq_ignore_ascii_case(strip_git_suffix(DEFAULT_REPO_URL)) {
        return format!("{INSTALLER_HOST}/{INSTALLER_FILE}");
    }
    if let Some(slug) = normalized.strip_prefix("https://github.com/") {
        return format!(
            "https://raw.githubusercontent.com/{slug}/{INSTALLER_BRANCH}/{INSTALLER_FILE}"
        );
    }
    format!("{base}/{INSTALLER_FILE}")
}

/// What the environment says about this run's check, given the raw value of
/// [`UPDATE_ENV`] (`None` when unset): `0`/`false`/`no`/`off` is
/// `Some(false)`; any other set value is `Some(true)`; unset is `None`, which
/// defers to the file's `enabled`. Seeds the `/settings` row and never gets
/// written back.
#[must_use]
pub fn enabled_by_env(value: Option<&str>) -> Option<bool> {
    let raw = value?;
    let off = matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    );
    Some(!off)
}

/// The banner's text (`ui::update_notice_lines` frames and wraps it): both
/// versions, the release page, `command` — what updates this install,
/// normally [`update_command`] — and the opt-out. Inline markdown marks the
/// labels and commands; the blank line separates the news from the opt-out,
/// which is the card's shape.
#[must_use]
pub fn notice(current: &str, latest: &str, repo: &str, command: &str) -> String {
    let current = current.strip_prefix('v').unwrap_or(current);
    let latest = latest.strip_prefix('v').unwrap_or(latest);
    let page = release_page_url(repo, latest);
    match zeroth_state::i18n::lang() {
        zeroth_state::i18n::Lang::En => format!(
            "{APP_NAME} **v{latest}** is out — you are running v{current}.\n\
             **What's new** {page}\n\
             **Update** run `{command}`, then restart.\n\n\
             **Turn off** `/settings → Update check` or `{UPDATE_ENV}=0`"
        ),
        zeroth_state::i18n::Lang::Zh => format!(
            "{APP_NAME} **v{latest}** 已发布 —— 你正在运行 v{current}。\n\
             **更新内容** {page}\n\
             **更新** 运行 `{command}`，然后重启。\n\n\
             **关闭** `/settings → Update check` 或 `{UPDATE_ENV}=0`"
        ),
    }
}

/// Whether an executable lives in a `cargo` build tree — `target/{profile}/`
/// or `target/{triple}/{profile}/`, for the profiles this crate builds in:
/// `debug`, `release`, and `dist` (the shipping profile,
/// `docs/ops/binary-size.md`). Such a path is a checkout, not an install, so
/// `zeroth update` refuses to overwrite it and points at
/// `git pull && cargo build`.
#[must_use]
pub fn is_cargo_build_dir(exe: &Path) -> bool {
    let Some(profile) = exe.parent() else {
        return false;
    };
    let profile_name = profile.file_name();
    let is_profile = ["debug", "release", "dist"]
        .iter()
        .any(|name| profile_name.is_some_and(|actual| actual == *name));
    if !is_profile {
        return false;
    }
    let in_target = |dir: Option<&Path>| {
        dir.and_then(Path::file_name)
            .is_some_and(|name| name == "target")
    };
    let above = profile.parent();
    in_target(above) || in_target(above.and_then(Path::parent))
}

/// Whether a fetched body really is the one-line installer rather than a
/// captive portal or error page served with `200`: it needs the shebang, the
/// closing `main "$@"`, and the variable `zeroth update` passes it.
#[must_use]
pub fn looks_like_installer(text: &str) -> bool {
    text.contains("ZEROTH_INSTALL_DIR")
        && text.starts_with("#!/bin/sh")
        && text.contains("\nmain \"$@\"")
}

/// Fetch the installer text from [`installer_url`] — the boundary call
/// `zeroth update` makes before running it from a file. A body that does not
/// pass [`looks_like_installer`] is refused: `sh` would happily execute an
/// HTML page and exit 0.
///
/// # Errors
/// The transport error, a non-`2xx` answer, or a body that is not the
/// installer, as text.
pub fn fetch_installer(repo: &str, current_version: &str) -> Result<String, String> {
    let target = installer_url(repo);
    // Use a throwaway client here, not the cached provider client: this runs
    // once a day, and a cached client leaves reqwest's runtime thread alive
    // for the whole session — the only idle wakeup source measured in
    // `docs/ops/startup.md`. Dropping this client drops that thread too.
    let http = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let reply = http
        .get(&target)
        .header(
            "user-agent",
            zeroth_model::types::user_agent(current_version),
        )
        .send()
        .map_err(|err| err.to_string())?;
    let code = reply.status();
    if !code.is_success() {
        return Err(format!("{target} answered {code}"));
    }
    let body = reply.text().map_err(|err| err.to_string())?;
    if !looks_like_installer(&body) {
        return Err(format!("{target} did not serve the installer"));
    }
    Ok(body)
}

/// Ask the repository for its newest release — the boundary call the worker
/// thread (and `zeroth update`) makes. One `HEAD` to [`latest_url`], follow
/// GitHub's redirect to the release page, and read the tag from where it
/// landed: no API (hence no rate limit), no body, and no identifier beyond
/// the `zeroth/{version}` user agent on every request. A throwaway client
/// keeps the check from adding a second connection pool to a process that
/// idles all day.
///
/// # Errors
/// The transport error, a non-`2xx` response (a repository without a release
/// answers 404), or a final URL naming no version, as text.
pub fn fetch_latest(repo: &str, current_version: &str) -> Result<String, String> {
    let target = latest_url(repo);
    // Throwaway client for the same reason as `fetch_installer`: the request
    // runs once a day, so its runtime thread must not outlive it.
    let http = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let reply = http
        .head(&target)
        .header(
            "user-agent",
            zeroth_model::types::user_agent(current_version),
        )
        .send()
        .map_err(|err| err.to_string())?;
    let code = reply.status();
    if !code.is_success() {
        return Err(format!("{target} answered {code}"));
    }
    let landed = reply.url().as_str();
    match version_from_release_url(landed) {
        Some(version) if UpdateChannel::Latest.accepts_version(&version) => Ok(version),
        _ => Err(format!("no stable release tag in {landed}")),
    }
}

#[derive(Deserialize)]
struct ListedRelease {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    assets: Vec<ListedAsset>,
}

#[derive(Deserialize)]
struct ListedAsset {
    name: String,
}

fn select_release(
    releases: &[ListedRelease],
    channel: UpdateChannel,
    target: &str,
) -> Option<String> {
    let mut best: Option<(Version, &str)> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        let tag = release.tag_name.as_str();
        let Some(bare) = tag.strip_prefix('v') else {
            continue;
        };
        if !bare.starts_with(|ch: char| ch.is_ascii_digit()) {
            continue;
        }
        let Some(version) = release_version(bare) else {
            continue;
        };
        if release.prerelease != version.pre.is_some() || !channel.accepts(&version) {
            continue;
        }
        let archive = release_archive(tag, target);
        let has_asset = |wanted: &str| release.assets.iter().any(|asset| asset.name == wanted);
        let usable = has_asset(&archive) && has_asset("SHA256SUMS");
        if !usable {
            continue;
        }
        let better = best
            .as_ref()
            .is_none_or(|(seen, _)| version.cmp(seen) == Ordering::Greater);
        if better {
            best = Some((version, bare));
        }
    }
    best.map(|(_, bare)| bare.to_string())
}

/// The release-list URL for an **explicitly configured** API base, or `None`
/// when the caller configured none.
///
/// `None` is the usual answer and means "use the public feed and `HEAD`"
/// ([`fetch_channel`]), never `api.github.com`: that host's ceiling of 60
/// unauthenticated requests per hour is shared by every machine behind one
/// address, so defaulting to it would fail whole offices together.
fn releases_api_url(repo: &str, api_base: Option<&str>) -> Result<Option<String>, String> {
    let Some(base) = api_base.map(str::trim).filter(|base| !base.is_empty()) else {
        return Ok(None);
    };
    let url = url::Url::parse(repo).map_err(|err| err.to_string())?;
    let path = strip_git_suffix(url.path()).trim_start_matches('/');
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    let mut pieces = path.split('/');
    let owner = pieces.next().unwrap_or_default();
    let name = pieces.next().unwrap_or_default();
    if !valid(owner) || !valid(name) || pieces.next().is_some() {
        return Err("update repository must name one owner/repository".to_string());
    }
    Ok(Some(format!(
        "{}/repos/{owner}/{name}/releases?per_page=100",
        trimmed(base)
    )))
}

fn current_asset_target() -> Option<&'static str> {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "linux" if arch == "x86_64" => Some("x86_64-unknown-linux-gnu"),
        "linux" if arch == "aarch64" => Some("aarch64-unknown-linux-gnu"),
        "macos" if arch == "x86_64" => Some("x86_64-apple-darwin"),
        "macos" if arch == "aarch64" => Some("aarch64-apple-darwin"),
        _ => None,
    }
}

/// Resolve a release for the selected channel. Latest keeps its cheap `HEAD`;
/// the early-access channels read GitHub's published release list. Neither
/// installs anything.
///
/// # Errors
/// Transport, invalid release data, or no eligible release/archive for the
/// platform.
pub fn fetch_channel(
    repo: &str,
    current: &str,
    channel: UpdateChannel,
    api_base: Option<&str>,
) -> Result<String, String> {
    if channel == UpdateChannel::Latest {
        return fetch_latest(repo, current);
    }
    let target = current_asset_target().ok_or("no release archive for this platform")?;
    if let Some(url) = releases_api_url(repo, api_base)? {
        // With an explicit API base (a mirror or fixture), keep the JSON
        // path: it is the caller's own server, so its quota is their concern.
        return fetch_channel_api(current, channel, &url);
    }
    let feed = releases_feed_url(repo);
    let body = fetch_body(&feed, current).map_err(|err| {
        format!(
            "{err}\nGitHub's release feed needs no token; if you are behind a proxy that blocks it, \
             ZEROTH_UPDATE_API_BASE can point at a mirror."
        )
    })?;
    let tags = tags_from_feed(&String::from_utf8_lossy(&body));
    let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
    let candidates = preview_candidates(&tag_refs, current, channel);
    if candidates.is_empty() {
        // Nothing newer is "up to date", not an error. Returning the running
        // version keeps `is_newer` false for every caller and lets the notice
        // path record it just as the stable path does.
        return Ok(current.to_string());
    }
    // Walk upward, stopping at the newest tag with an archive this platform
    // can install: one `HEAD` per tag, answered from the release's download
    // route rather than the API quota.
    for candidate in candidates.iter().rev() {
        let tag = format!("v{candidate}");
        let archive = release_archive(&tag, target);
        let asset = release_asset_url(repo, &tag, &archive);
        if probe_asset(&asset, current)? {
            return Ok(candidate.clone());
        }
    }
    Err(format!(
        "no {} release with a {target} archive in the release feed",
        channel.name()
    ))
}

fn fetch_channel_api(current: &str, channel: UpdateChannel, api: &str) -> Result<String, String> {
    let target = current_asset_target().ok_or("no release archive for this platform")?;
    let body = fetch_body(api, current)?;
    let releases: Vec<ListedRelease> = serde_json::from_slice(&body)
        .map_err(|err| format!("invalid GitHub release list: {err}"))?;
    select_release(&releases, channel, target).ok_or_else(|| {
        format!(
            "no {} release with a {target} archive and checksum",
            channel.name()
        )
    })
}

fn fetch_body(url: &str, current: &str) -> Result<Vec<u8>, String> {
    let http = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let response = http
        .get(url)
        .header("user-agent", zeroth_model::types::user_agent(current))
        .send()
        .map_err(|err| format!("{url}: {err}"))?
        .error_for_status()
        .map_err(|err| format!("{url} answered {err}"))?;
    const BODY_LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    response
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("{url}: {err}"))?;
    if bytes.len() as u64 > BODY_LIMIT {
        return Err(format!("{url} answered more than {BODY_LIMIT} bytes"));
    }
    Ok(bytes)
}

/// Does a release asset exist? One `HEAD`, following GitHub's redirect to
/// the archive's storage host. A `404` only means this platform has no
/// archive in that release (a normal answer); any other non-`2xx` — a
/// throttled mirror, a captive portal — is an error.
fn probe_asset(url: &str, current: &str) -> Result<bool, String> {
    let http = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let response = http
        .head(url)
        .header("user-agent", zeroth_model::types::user_agent(current))
        .send()
        .map_err(|err| format!("{url}: {err}"))?;
    match response.status() {
        status if status.is_success() => Ok(true),
        status if status.as_u16() == 404 => Ok(false),
        status => Err(format!("{url} answered {status}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn channel_selection_follows_the_build_until_an_override_arrives() {
        let inferred = [
            ("0.26.0", UpdateChannel::Latest),
            ("0.26.0-rc.2", UpdateChannel::Rc),
            ("0.26.0-nightly.3", UpdateChannel::Dev),
            ("0.26.0-unknown", UpdateChannel::Latest),
        ];
        for (version, expected) in inferred {
            assert_eq!(
                UpdateChannel::resolve(version, None),
                Ok(expected),
                "{version}"
            );
        }
        // Current names are latest / rc / dev; stable and preview remain
        // accepted so an old ZEROTH_UPDATE_CHANNEL does not break a launch.
        let overridden = [
            ("0.26.0-dev.3", "latest", UpdateChannel::Latest),
            ("0.26.0-dev.3", "stable", UpdateChannel::Latest),
            ("0.26.0", "rc", UpdateChannel::Rc),
            ("0.26.0", "preview", UpdateChannel::Rc),
        ];
        for (version, flag, expected) in overridden {
            assert_eq!(
                UpdateChannel::resolve(version, Some(flag)),
                Ok(expected),
                "{flag}"
            );
        }
        assert!(UpdateChannel::resolve("0.26.0", Some("typo")).is_err());
        assert_eq!(
            [
                UpdateChannel::Latest.name(),
                UpdateChannel::Rc.name(),
                UpdateChannel::Dev.name(),
            ],
            ["latest", "rc", "dev"]
        );
        assert_ne!(
            UpdateChannel::Rc.cache_filename(),
            UpdateChannel::Dev.cache_filename()
        );
    }

    #[test]
    fn dated_prereleases_sort_across_builds_days_and_channels() {
        let ordered = [
            ("0.27.0-dev.20261203.2", "0.27.0-dev.20261203.10"),
            ("0.27.0-dev.20261203.99", "0.27.0-dev.20261204.1"),
            ("0.27.0-rc.20261203.2", "0.27.0-rc.20261203.10"),
            ("0.27.0-dev.20261204.99", "0.27.0-rc.20261203.1"),
            ("0.27.0-rc.20261203.10", "0.27.0"),
            ("0.27.0", "0.27.1"),
        ];
        for (older, newer) in ordered {
            assert!(is_newer(older, newer), "{newer} should supersede {older}");
            assert!(
                !is_newer(newer, older),
                "{older} must not supersede {newer}"
            );
        }
        assert!(release_version("0.27.0-dev.20261203.01").is_none());
    }

    #[test]
    fn release_selection_filters_channels_drafts_tags_and_target_assets() {
        const TARGET: &str = "x86_64-unknown-linux-gnu";
        fn release(tag: &str, prerelease: bool, draft: bool, checksums: bool) -> ListedRelease {
            let archive = ListedAsset {
                name: format!("zeroth-{tag}-{TARGET}.tar.gz"),
            };
            let mut assets = vec![archive];
            if checksums {
                assets.push(ListedAsset {
                    name: "SHA256SUMS".into(),
                });
            }
            ListedRelease {
                tag_name: tag.into(),
                prerelease,
                draft,
                assets,
            }
        }
        let releases = [
            release("v0.26.0-rc.2", true, false, true),
            release("v0.26.0-rc.10", true, false, true),
            release("v0.26.0-rc.30", true, false, false),
            release("v0.26.0-preview.40", false, false, true),
            release("v0.25.9", false, false, true),
            release("v0.27.0-dev.7", true, false, true),
            release("v0.29.0", false, true, true),
            release("v0.30.0-experimental.1", true, false, true),
            release("v0.31.0-rc.01", true, false, true),
            release("v0.32.0+bad/path", false, false, true),
        ];
        let pick = |channel, target| select_release(&releases, channel, target);
        let expected = [
            (UpdateChannel::Latest, "0.25.9"),
            (UpdateChannel::Rc, "0.26.0-rc.10"),
            (UpdateChannel::Dev, "0.27.0-dev.7"),
        ];
        for (channel, tag) in expected {
            assert_eq!(pick(channel, TARGET).as_deref(), Some(tag), "{channel:?}");
        }
        assert_eq!(pick(UpdateChannel::Dev, "aarch64-apple-darwin"), None);
        assert!(!is_newer("0.28.0-dev.1", "0.27.0-dev.7"));
    }

    #[test]
    fn the_rest_path_requires_an_explicit_api_base_and_never_defaults_to_githubs() {
        // With no configured base the caller gets the feed path, not a call
        // to api.github.com and its 60/hour unauthenticated ceiling.
        assert_eq!(
            releases_api_url("https://github.com/example/zeroth/", None),
            Ok(None)
        );
        assert_eq!(
            releases_api_url("https://github.com/example/zeroth/", Some("  ")),
            Ok(None)
        );
        // A configured base belongs to the caller, whose quota it is; the
        // repository must still resolve to one owner/repo.
        assert_eq!(
            releases_api_url(
                "http://127.0.0.1:4000/example/zeroth",
                Some("http://127.0.0.1:4000/api")
            ),
            Ok(Some(
                "http://127.0.0.1:4000/api/repos/example/zeroth/releases?per_page=100".to_string()
            )),
        );
        assert!(
            releases_api_url(
                "https://github.com/example/zeroth/releases",
                Some("https://mirror.test")
            )
            .is_err(),
            "a repository URL must still name exactly owner/repo"
        );
    }

    #[test]
    fn the_feed_url_points_at_the_release_notes_feed() {
        assert_eq!(
            releases_feed_url("https://github.com/yxxbc/zeroth.git/"),
            "https://github.com/yxxbc/zeroth.git/releases.atom"
        );
        assert_eq!(
            releases_feed_url("http://127.0.0.1:4000/test/zeroth"),
            "http://127.0.0.1:4000/test/zeroth/releases.atom"
        );
    }

    #[test]
    fn versions_parse_with_or_without_the_v_and_ignore_build_metadata() {
        let plain = parse_version("0.1.0").expect("plain");
        assert_eq!((plain.major, plain.minor, plain.patch), (0, 1, 0));
        assert!(plain.pre.is_none());
        assert_eq!(
            parse_version("v0.1.0"),
            parse_version("0.1.0"),
            "v is noise"
        );
        assert_eq!(
            parse_version("1.2.3+build.7"),
            parse_version("1.2.3"),
            "build metadata never orders"
        );
        let pre = parse_version("0.2.0-rc.1").expect("pre-release");
        assert_eq!(pre.pre.as_deref(), Some("rc.1"));
        for bad in [
            "", "0.1", "0.1.0.0", "a.b.c", "1.2.3-", "01.0.0", "v", "0.1.0 ",
        ] {
            assert!(parse_version(bad).is_none(), "{bad:?} must not parse");
        }
    }

    #[test]
    fn a_prerelease_precedes_its_release_and_orders_by_identifier() {
        let v = |text: &str| parse_version(text).unwrap();
        assert!(v("0.2.0-rc.1") < v("0.2.0"));
        assert!(v("0.2.0-alpha") < v("0.2.0-beta"));
        assert!(
            v("0.2.0-rc.9") < v("0.2.0-rc.10"),
            "numeric identifiers compare as numbers"
        );
        assert!(
            v("0.2.0-rc.1") < v("0.2.0-rc.1.1"),
            "a longer identifier list is later"
        );
        assert!(
            v("0.2.0-1") < v("0.2.0-a"),
            "numeric identifiers sort before alphanumeric"
        );
        assert!(
            v("0.1.9") < v("0.2.0-rc.1"),
            "a pre-release of a later version is still later"
        );
    }

    #[test]
    fn is_newer_compares_versions_not_strings() {
        assert!(is_newer("0.9.0", "0.10.0"), "0.10 > 0.9 numerically");
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.1.0", "v0.2.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(
            !is_newer("0.2.0", "0.1.9"),
            "a dev build ahead of the last release"
        );
        assert!(!is_newer("0.2.0-rc.1", "0.1.9"));
        assert!(
            is_newer("0.2.0-rc.1", "0.2.0"),
            "the release supersedes its candidate"
        );
        assert!(!is_newer("0.1.0", "latest"), "garbage is never newer");
        assert!(!is_newer("garbage", "0.2.0"), "and never a baseline");
    }

    #[test]
    fn the_release_tag_comes_from_the_redirects_final_url() {
        assert_eq!(
            version_from_release_url("https://github.com/yxxbc/zeroth/releases/tag/v0.2.0"),
            Some("0.2.0".to_string())
        );
        assert_eq!(
            version_from_release_url("http://127.0.0.1:8000/releases/tag/v9.9.9?x=1"),
            Some("9.9.9".to_string()),
            "a query string is not part of the tag"
        );
        assert_eq!(
            version_from_release_url("https://github.com/yxxbc/zeroth/releases/tag/v0.2.0-rc.1"),
            Some("0.2.0-rc.1".to_string())
        );
        let not_tags = [
            "https://github.com/yxxbc/zeroth/releases",
            "https://github.com/yxxbc/zeroth/releases/latest",
            "https://github.com/yxxbc/zeroth/releases/tag/nightly",
            "https://github.com/yxxbc/zeroth/releases/tag/",
            "",
        ];
        for url in not_tags {
            assert_eq!(version_from_release_url(url), None, "{url:?}");
        }
    }

    #[test]
    fn a_check_happens_at_most_once_per_utc_day() {
        let mut file = UpdateFile::default();
        assert!(should_check(&file, "2026-09-12"), "never checked");
        file.record_check("2026-09-12", Some("0.2.0"));
        assert!(!should_check(&file, "2026-09-12"), "checked today");
        assert!(should_check(&file, "2026-09-13"), "a new day");
        assert_eq!(file.latest.as_deref(), Some("0.2.0"));
        file.record_check("2026-09-13", None);
        assert_eq!(file.last_check_day.as_deref(), Some("2026-09-13"));
        assert_eq!(
            file.latest.as_deref(),
            Some("0.2.0"),
            "a failed check keeps what it knew"
        );
    }

    #[test]
    fn the_banner_is_due_for_a_newer_release_once_per_day() {
        let mut file = UpdateFile::default();
        assert_eq!(
            notice_due(&file, "0.1.0", "2026-09-12"),
            None,
            "nothing known yet"
        );
        file.record_check("2026-09-12", Some("0.1.0"));
        assert_eq!(notice_due(&file, "0.1.0", "2026-09-12"), None, "up to date");
        file.record_check("2026-09-12", Some("0.2.0"));
        assert_eq!(
            notice_due(&file, "0.1.0", "2026-09-12"),
            Some("0.2.0".to_string()),
            "newer and never shown"
        );
        file.record_notice("2026-09-12");
        assert_eq!(
            notice_due(&file, "0.1.0", "2026-09-12"),
            None,
            "already shown today"
        );
        assert_eq!(
            notice_due(&file, "0.1.0", "2026-09-13"),
            Some("0.2.0".to_string()),
            "daily, not once ever: the user still has not updated"
        );
        assert_eq!(
            notice_due(&file, "0.2.0", "2026-09-13"),
            None,
            "updated: quiet again"
        );
        assert_eq!(
            notice_due(&file, "0.3.0-dev", "2026-09-13"),
            None,
            "a build ahead of the release is never nagged"
        );
    }

    #[test]
    fn update_json_round_trips_and_reads_a_bad_file_as_defaults() {
        let mut file = UpdateFile::default();
        assert!(file.enabled, "opt-out: on by default");
        file.enabled = false;
        file.record_check("2026-09-12", Some("0.2.0"));
        file.record_notice("2026-09-12");
        let back = UpdateFile::parse(&file.to_json());
        assert_eq!(back, file);
        let json = file.to_json();
        for key in ["enabled", "last_check_day", "latest", "notice_day"] {
            assert!(
                json.contains(&format!("\"{key}\"")),
                "every field written: {json}"
            );
        }
        for bad in ["", "{not json"] {
            assert_eq!(UpdateFile::parse(bad), UpdateFile::default(), "{bad:?}");
        }
        assert_eq!(
            UpdateFile::parse(r#"{"enabled": "yes"}"#),
            UpdateFile::default(),
            "wrong type"
        );
        let partial = UpdateFile::parse(r#"{"latest": "0.2.0"}"#);
        assert!(partial.enabled && partial.latest.as_deref() == Some("0.2.0"));
    }

    #[test]
    fn urls_are_built_from_the_repository() {
        let repo = "https://github.com/yxxbc/zeroth";
        assert_eq!(
            latest_url(repo),
            "https://github.com/yxxbc/zeroth/releases/latest"
        );
        assert_eq!(
            release_page_url(repo, "0.2.0"),
            "https://github.com/yxxbc/zeroth/releases/tag/v0.2.0"
        );
        assert_eq!(
            installer_url(repo),
            "https://zeroth.yxxbc.bid/install.sh",
            "the project's own installer has a short public host"
        );
        assert_eq!(
            installer_url("https://github.com/yxxbc/zeroth/"),
            "https://zeroth.yxxbc.bid/install.sh",
            "a trailing slash is tolerated"
        );
        assert_eq!(
            installer_url("https://github.com/someone/zeroth"),
            "https://raw.githubusercontent.com/someone/zeroth/main/install.sh",
            "a fork keeps GitHub's raw host"
        );
        assert_eq!(
            installer_url("http://127.0.0.1:8000"),
            "http://127.0.0.1:8000/install.sh",
            "a stand-in server serves it beside the releases"
        );
        assert_eq!(
            latest_url("http://127.0.0.1:8000/"),
            "http://127.0.0.1:8000/releases/latest"
        );
        assert_eq!(DEFAULT_REPO_URL, repo, "the manifest's repository");
    }

    #[test]
    fn enabled_by_env_uses_the_apps_on_off_grammar() {
        assert_eq!(enabled_by_env(None), None, "unset: the file decides");
        let off_values = ["0", "false", "no", "off", " OFF "];
        for value in off_values {
            assert_eq!(enabled_by_env(Some(value)), Some(false), "{value:?}");
        }
        let on_values = ["1", "true", "yes", "", "anything"];
        for value in on_values {
            assert_eq!(enabled_by_env(Some(value)), Some(true), "{value:?}");
        }
    }

    #[test]
    fn the_banner_names_both_versions_the_page_the_command_and_the_opt_out() {
        let text = notice("0.1.0", "0.2.0", DEFAULT_REPO_URL, &update_command(None));
        assert!(
            text.starts_with(zeroth_model::types::APP_NAME),
            "speaks the app's name first: {text}"
        );
        assert!(text.contains("**v0.2.0**"), "{text}");
        assert!(text.contains("v0.1.0"), "{text}");
        assert!(
            text.contains("https://github.com/yxxbc/zeroth/releases/tag/v0.2.0"),
            "{text}"
        );
        assert!(text.contains("`zeroth update`"), "{text}");
        assert!(text.contains("`/settings → Update check`"), "{text}");
        assert!(text.contains(&format!("`{UPDATE_ENV}=0`")), "{text}");
        assert_eq!(
            text.matches("\n\n").count(),
            1,
            "one blank line separates the opt-out"
        );
    }

    #[test]
    fn a_fetched_installer_must_look_like_the_installer() {
        let real =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"))
                .expect("the checkout's install.sh");
        assert!(looks_like_installer(&real), "the real script passes");
        let fakes = [
            "",
            "<!DOCTYPE html><html>captive portal</html>",
            "#!/bin/sh\necho hi\n",
            "404: Not Found",
        ];
        for fake in fakes {
            assert!(!looks_like_installer(fake), "{fake:?}");
        }
    }

    #[test]
    fn a_cargo_build_dir_is_recognised() {
        let build_dirs = [
            "/home/u/src/zeroth/target/debug/zeroth",
            "/home/u/src/zeroth/target/release/zeroth",
            "/home/u/src/zeroth/target/x86_64-unknown-linux-gnu/release/zeroth",
            "target/debug/zeroth",
            // The shipping profile (docs/ops/binary-size.md): cargo build
            // --profile dist, including the per-target layout release.sh
            // produces.
            "/home/u/src/zeroth/target/dist/zeroth",
            "/home/u/src/zeroth/target/aarch64-unknown-linux-gnu/dist/zeroth",
        ];
        for path in build_dirs {
            assert!(is_cargo_build_dir(Path::new(path)), "{path}");
        }
        let installed = [
            "/home/u/.local/bin/zeroth",
            "/usr/local/bin/zeroth",
            "/home/u/.cargo/bin/zeroth",
            "/home/u/target-practice/zeroth",
            "/home/u/target/zeroth",
            // A profile-like directory outside a `target/` is not a build.
            "/home/u/dist/zeroth",
            "/opt/zeroth/dist/zeroth",
        ];
        for path in installed {
            assert!(!is_cargo_build_dir(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn a_package_manager_install_is_identified_by_where_it_unpacked() {
        let managed = [
            (
                "/usr/local/lib/node_modules/@yxxbc/zeroth/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Npm,
            ),
            (
                "/home/u/.nvm/versions/node/v24.11.0/lib/node_modules/@yxxbc/zeroth/node_modules/@yxxbc/zeroth-linux-arm64/bin/zeroth",
                PackageManager::Npm,
            ),
            (
                "/opt/homebrew/lib/node_modules/@yxxbc/zeroth/node_modules/@yxxbc/zeroth-darwin-arm64/bin/zeroth",
                PackageManager::Npm,
            ),
            // pnpm unpacks into its store, `node_modules/.pnpm`.
            (
                "/home/u/.local/share/pnpm/global/5/node_modules/.pnpm/@yxxbc+zeroth-linux-x64@0.12.0/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Pnpm,
            ),
            // Bun keeps global packages under ~/.bun.
            (
                "/home/u/.bun/install/global/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Bun,
            ),
            // Yarn classic keeps them under its global directory.
            (
                "/home/u/.config/yarn/global/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Yarn,
            ),
        ];
        for (exe, manager) in managed {
            assert_eq!(package_manager(Path::new(exe)), Some(manager), "{exe}");
        }
        let unmanaged = [
            "/home/u/.local/bin/zeroth",
            "/usr/bin/zeroth",
            "/home/u/src/zeroth/target/release/zeroth",
            // A directory that merely resembles one is not one.
            "/home/u/node_modules_backup/zeroth",
            "/home/u/.pnpm/zeroth",
            "/home/u/.bun/bin/zeroth",
        ];
        for exe in unmanaged {
            assert_eq!(package_manager(Path::new(exe)), None, "{exe}");
        }
    }

    #[test]
    fn each_package_manager_updates_its_own_install() {
        assert_eq!(update_command(None), "zeroth update");
        let managers = [
            (
                PackageManager::Npm,
                "npm",
                "npm install -g @yxxbc/zeroth@latest",
            ),
            (
                PackageManager::Pnpm,
                "pnpm",
                "pnpm add -g @yxxbc/zeroth@latest",
            ),
            (
                PackageManager::Yarn,
                "Yarn",
                "yarn global add @yxxbc/zeroth@latest",
            ),
            (
                PackageManager::Bun,
                "Bun",
                "bun add -g @yxxbc/zeroth@latest",
            ),
        ];
        for (manager, name, command) in managers {
            assert_eq!(manager.name(), name);
            assert_eq!(update_command(Some(manager)), command);
        }
    }

    #[test]
    fn the_banner_speaks_the_active_language() {
        let text = zeroth_state::i18n::with_lang(zeroth_state::i18n::Lang::Zh, || {
            notice("0.1.0", "0.2.0", DEFAULT_REPO_URL, &update_command(None))
        });
        assert!(text.contains("已发布"), "{text}");
        assert!(text.contains("v0.2.0") && text.contains("v0.1.0"), "{text}");
        assert!(text.contains("**更新**"), "{text}");
    }

    #[test]
    fn the_banner_names_the_command_that_updates_this_install() {
        let npm = update_command(Some(PackageManager::Npm));
        let text = notice("0.1.0", "0.2.0", DEFAULT_REPO_URL, &npm);
        assert!(
            text.contains("**Update** run `npm install -g @yxxbc/zeroth@latest`, then restart."),
            "{text}"
        );
        assert!(
            !text.contains("`zeroth update`"),
            "never the command that would reinstall under node_modules: {text}"
        );
    }

    // --- feed + HEAD path (no REST API, hence no 60/hour cap) ---

    #[test]
    fn tags_come_from_the_release_feed_in_published_order() {
        // GitHub's releases.atom lists the ten newest releases, newest first.
        // Only entries linked to a /releases/tag/ page are releases; the
        // feed's channel header is not a tag.
        let feed = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<feed xmlns="http://www.w3.org/2005/Atom">"#,
            r#"<title>Release notes from Zeroth</title>"#,
            r#"<entry><title>v0.28.0-rc.20261204.1</title>"#,
            r#"<link rel="alternate" type="text/html" href="https://github.com/o/r/releases/tag/v0.28.0-rc.20261204.1"/></entry>"#,
            r#"<entry><link rel="alternate" type="text/html" href="https://github.com/o/r/releases/tag/v0.27.1"/>"#,
            r#"<title>v0.27.1</title></entry>"#,
            r#"<entry><title>not a release</title>"#,
            r#"<link rel="alternate" type="text/html" href="https://github.com/o/r/compare/v0.27.0...v0.27.1"/></entry>"#,
            r#"</feed>"#,
        );
        assert_eq!(
            tags_from_feed(feed),
            vec!["v0.28.0-rc.20261204.1".to_string(), "v0.27.1".to_string()]
        );
        assert!(tags_from_feed("<html>a sign-in page</html>").is_empty());
    }

    #[test]
    fn candidates_are_newer_tags_the_channel_accepts_in_version_order() {
        // Newest-first matters: the walk stops at the first tag whose archive
        // exists, so a tag no release carried must not hide the one below it.
        let tags = [
            "v0.30.0-experimental.1",
            "v0.31.0-rc.01",
            "backup/pre-merge",
            "v0.28.0-rc.9",
            "v0.29.0-rc.2",
            "v0.28.0",
            "v0.27.1",
        ];
        let rc = preview_candidates(&tags, "0.27.1", UpdateChannel::Rc);
        assert_eq!(
            rc,
            vec![
                "0.28.0-rc.9".to_string(),
                "0.28.0".to_string(),
                "0.29.0-rc.2".to_string(),
            ],
            "every channel graduates to stable; an unknown prerelease head \
             (`experimental`) and a malformed tag (`rc.01`) are refused"
        );
        assert_eq!(
            preview_candidates(&tags, "0.27.1", UpdateChannel::Dev),
            vec![
                "0.28.0-rc.9".to_string(),
                "0.28.0".to_string(),
                "0.29.0-rc.2".to_string(),
            ]
        );
        assert_eq!(
            preview_candidates(&tags, "0.30.0-evolving.2", UpdateChannel::Rc),
            Vec::<String>::new(),
            "nothing newer is a candidate"
        );
    }

    #[test]
    fn the_asset_probe_targets_the_archive_and_its_checksums() {
        let archive = release_archive("v0.28.0-rc.1", "aarch64-apple-darwin");
        assert_eq!(archive, "zeroth-v0.28.0-rc.1-aarch64-apple-darwin.tar.gz");
        assert_eq!(
            release_asset_url("https://github.com/o/r", "v0.28.0-rc.1", &archive),
            "https://github.com/o/r/releases/download/v0.28.0-rc.1/zeroth-v0.28.0-rc.1-aarch64-apple-darwin.tar.gz"
        );
    }

    #[test]
    fn channel_parsing_and_github_git_suffix_normalize_cleanly() {
        assert_eq!(UpdateChannel::from_name(" Dev "), Some(UpdateChannel::Dev));
        assert_eq!(UpdateChannel::from_name("PREVIEW"), Some(UpdateChannel::Rc));
        assert_eq!(
            UpdateChannel::resolve("0.27.0-DEV.20261203.1", None),
            Ok(UpdateChannel::Dev)
        );
        assert_eq!(
            UpdateChannel::resolve("0.27.0-RC.1", None),
            Ok(UpdateChannel::Rc)
        );
        assert_eq!(
            releases_api_url("https://github.com/yxxbc/zeroth.git/", None),
            Ok(None),
            "the public API is never the default"
        );
        assert_eq!(
            installer_url("https://github.com/yxxbc/Zeroth.git"),
            format!("{INSTALLER_HOST}/{INSTALLER_FILE}")
        );
        assert_eq!(
            installer_url("https://github.com/someone/fork.git"),
            "https://raw.githubusercontent.com/someone/fork/main/install.sh"
        );
    }
}
