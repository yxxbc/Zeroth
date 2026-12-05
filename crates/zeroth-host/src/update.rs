//! Update check — **once a day, is there a newer release?** (`docs/ops/update.md`)
//!
//! Pure half: the `update.json` format ([`UpdateFile`]), the version grammar
//! and ordering ([`Version`], [`is_newer`]), the tag read off GitHub's
//! `/releases/latest` redirect ([`version_from_release_url`]), the once-a-day
//! decisions ([`should_check`], [`notice_due`]), the URLs built off the
//! repository ([`latest_url`], [`release_page_url`], [`installer_url`]), the
//! environment predicate ([`enabled_by_env`]), the card's text ([`notice`]),
//! the two guards `zeroth update` needs ([`is_cargo_build_dir`], and
//! [`package_manager`] for an install npm or its kin own — whose own command,
//! [`update_command`], the card names instead). No
//! clock, no filesystem, no network: the boundary (`tui::update`) reads the
//! UTC date, does the read-modify-write over the file and spawns the request
//! — [`fetch_channel`] does the network check on its worker thread.

use std::cmp::Ordering;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use zeroth_model::types::APP_NAME;

/// The file's name under the config home: `{config_home}/update.json` — its
/// own file, per user, like `tips.json` (`docs/state/per-directory-state.md`).
pub const UPDATE_FILE_NAME: &str = "update.json";

/// The app's own on/off switch for a run (`0`/`false`/`no`/`off` = off, the
/// grammar every `ZEROTH_*` flag uses). Seeds the `/settings` row; never
/// written back.
pub const UPDATE_ENV: &str = "ZEROTH_UPDATE_CHECK";

/// Overrides [`DEFAULT_REPO_URL`] for a run — a fork, or the smoke suite's
/// stand-in server (`scripts/release/release_server.py`).
pub const REPO_URL_ENV: &str = "ZEROTH_UPDATE_URL";

/// Selects the release channel for this process without changing the binary.
pub const CHANNEL_ENV: &str = "ZEROTH_UPDATE_CHANNEL";

/// Optional release-list API base, independent of provider authentication.
pub const API_BASE_ENV: &str = "ZEROTH_UPDATE_API_BASE";

/// The three release channels a build can ride, named for the version shape
/// each one installs:
///
/// - [`Latest`](Self::Latest) — a plain `X.Y.Z`: the 正式版.
/// - [`Rc`](Self::Rc) — `X.Y.Z-rc.N`: the 预览版, a release candidate.
/// - [`Dev`](Self::Dev) — `X.Y.Z-dev.DATE.N`: the 开发版, built between cycles.
///
/// Every channel accepts newer latest releases; `Latest` never opts into a
/// pre-release, and `Rc` never drops back to a dev build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    Latest,
    Rc,
    Dev,
}

impl UpdateChannel {
    /// Parse one of the public channel names (case-insensitive, trimmed):
    /// `latest`, `rc`, `dev`. `stable` and `preview` are accepted as the
    /// names an earlier build printed, so an old `ZEROTH_UPDATE_CHANNEL`
    /// keeps working instead of failing the run.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "latest" | "stable" => Some(Self::Latest),
            "rc" | "preview" => Some(Self::Rc),
            "dev" => Some(Self::Dev),
            _ => None,
        }
    }

    /// An explicit channel wins; otherwise infer from the running version.
    ///
    /// # Errors
    /// The override is not one of `latest`, `rc`, or `dev`.
    pub fn resolve(current: &str, override_value: Option<&str>) -> Result<Self, &'static str> {
        match override_value
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(value) => Self::from_name(value)
                .ok_or("ZEROTH_UPDATE_CHANNEL must be latest, rc, or dev"),
            None => Ok(parse_version(current)
                .as_ref()
                .and_then(release_channel)
                .unwrap_or(Self::Latest)),
        }
    }

    /// The status file for a channel; the global enable switch remains in
    /// `update.json` even when a different channel is selected.
    #[must_use]
    pub const fn cache_filename(self) -> &'static str {
        match self {
            Self::Latest => UPDATE_FILE_NAME,
            Self::Rc => "update-rc.json",
            Self::Dev => "update-dev.json",
        }
    }

    /// Channel label for CLI diagnostics.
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

    /// Reject versions from other channels even when a cache is stale.
    #[must_use]
    pub fn accepts_version(self, version: &str) -> bool {
        release_version(version).is_some_and(|version| self.accepts(&version))
    }
}

fn release_channel(version: &Version) -> Option<UpdateChannel> {
    let head = version
        .pre
        .as_deref()
        .map(|pre| pre.split('.').next().unwrap_or(pre).to_ascii_lowercase());
    match head.as_deref() {
        None => Some(UpdateChannel::Latest),
        Some("rc" | "alpha" | "beta" | "preview") => Some(UpdateChannel::Rc),
        Some("dev" | "nightly" | "canary") => Some(UpdateChannel::Dev),
        _ => None,
    }
}

/// The repository whose releases are checked: Cargo.toml's own `repository`,
/// so a fork that edits the manifest checks its own releases.
pub const DEFAULT_REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// The one-line installer's name at the repository root, and the branch it
/// is served from ([`installer_url`]).
pub const INSTALLER_FILE: &str = "install.sh";
pub const INSTALLER_BRANCH: &str = "main";

/// The short public installer for this project. GitHub's raw host works but
/// makes the command a line people have to scroll; the site's own Worker
/// serves the same file at `zeroth.yxxbc.bid/install.sh`.
pub const INSTALLER_HOST: &str = "https://zeroth.yxxbc.bid";

/// The npm package that earlier releases were published under. An install npm
/// owns still names it, and every package manager's update command does too.
pub const NPM_PACKAGE: &str = "@yxxbc/zeroth";

/// A JavaScript package manager that can install [`NPM_PACKAGE`] — and then
/// owns the binary it unpacked, so its own command updates it, never
/// `zeroth update`: a file replaced behind the manager's back is put
/// back by its next install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    /// The manager's name as its own users write it.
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

/// Which package manager installed the binary at `exe` (the boundary's
/// `current_exe()`), or `None` when none did. Every one of them unpacks the
/// platform package's binary under a `node_modules` directory — nested under
/// the launcher (npm), hoisted (Bun, Yarn) or in pnpm's store — so that
/// component is the tell, and the layout around it names the manager:
/// pnpm's store is `node_modules/.pnpm`, Bun's global packages live under
/// `~/.bun`, Yarn classic's under `…/yarn/global/node_modules`; any other
/// `node_modules` is npm's. The path rather than an environment variable the
/// launcher sets: it holds however the binary was started, and it leaks
/// nothing into the environment of every command the agent runs.
#[must_use]
pub fn package_manager(exe: &Path) -> Option<PackageManager> {
    let parts: Vec<&std::ffi::OsStr> = exe
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    if !parts.iter().any(|part| *part == "node_modules") {
        return None;
    }
    if parts.iter().any(|part| *part == ".pnpm") {
        return Some(PackageManager::Pnpm);
    }
    if parts.iter().any(|part| *part == ".bun") {
        return Some(PackageManager::Bun);
    }
    if parts
        .windows(3)
        .any(|run| run[0] == "yarn" && run[1] == "global" && run[2] == "node_modules")
    {
        return Some(PackageManager::Yarn);
    }
    Some(PackageManager::Npm)
}

/// The command that updates this install: `zeroth update`, or — for an
/// install a package manager owns — that manager's own, installing the
/// newest [`NPM_PACKAGE`].
#[must_use]
pub fn update_command(manager: Option<PackageManager>) -> String {
    match manager {
        None => format!("{} update", APP_NAME.to_ascii_lowercase()),
        Some(PackageManager::Npm) => format!("npm install -g {NPM_PACKAGE}@latest"),
        Some(PackageManager::Pnpm) => format!("pnpm add -g {NPM_PACKAGE}@latest"),
        Some(PackageManager::Yarn) => format!("yarn global add {NPM_PACKAGE}@latest"),
        Some(PackageManager::Bun) => format!("bun add -g {NPM_PACKAGE}@latest"),
    }
}

/// What `update.json` holds: the switch, the last day a check ran, the
/// newest version that check saw, and the last day the card was shown.
///
/// Every field is written on every save — a status file the user may open —
/// and every field is optional on the way in ([`Self::parse`] is lenient), so
/// a partial, hand-edited or corrupt file reads as the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateFile {
    /// The user's standing choice — `true` until turned off (`/settings` →
    /// Update check). The environment can override it for a run
    /// ([`enabled_by_env`]) without moving it.
    pub enabled: bool,
    /// The UTC date (`YYYY-MM-DD`) of the last check that ran, delivered or
    /// not — one request per day per install is the promise, so a failed
    /// check is not retried until tomorrow.
    pub last_check_day: Option<String>,
    /// The newest release the last successful check saw, as a bare version
    /// (`0.2.0`, no `v`). Kept across failed checks: what was known stays
    /// known.
    pub latest: Option<String>,
    /// The UTC date the card was last committed under the banner, so a
    /// pending update is mentioned once a day — not once per launch, and not
    /// once ever.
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
    /// Parse an `update.json` body, best-effort: malformed, empty or
    /// wrongly-typed JSON yields the defaults, so a bad file costs at most
    /// one extra check.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// Serialize to pretty JSON for writing back — every field, always.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Note that a check ran on `day`, and what it found when it succeeded.
    /// A failed check (`None`) still stamps the day — the once-a-day bound is
    /// on attempts — and leaves the last known version alone.
    pub fn record_check(&mut self, day: &str, latest: Option<&str>) {
        self.last_check_day = Some(day.to_string());
        if let Some(latest) = latest {
            self.latest = Some(latest.to_string());
        }
    }

    /// Note that the card was committed on `day`.
    pub fn record_notice(&mut self, day: &str) {
        self.notice_day = Some(day.to_string());
    }
}

/// A release version: `major.minor.patch` with an optional pre-release
/// (`0.2.0-rc.1`). Orders as semver 2.0 does — a pre-release sorts *before*
/// its release, identifiers compare numerically when both are numbers and
/// as text otherwise, a numeric identifier before an alphanumeric one, and
/// a longer identifier list after a shorter equal prefix. Build metadata is
/// dropped at the parse; it never orders.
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
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => compare_pre_release(a, b),
            })
    }
}

/// Semver's pre-release ordering over two dot-separated identifier lists.
fn compare_pre_release(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// A numeric identifier: digits only, no leading zero unless it is `0`.
fn numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse().ok()
}

/// Parse `X.Y.Z`, `vX.Y.Z`, with an optional `-pre` and an ignored `+build`
/// — the shapes a release tag and Cargo.toml's `version` come in. Anything
/// else is `None`, and `None` is never newer than anything ([`is_newer`]).
#[must_use]
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let text = text.split_once('+').map_or(text, |(core, _build)| core);
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    if let Some(pre) = pre
        && (pre.is_empty()
            || !pre.split('.').all(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
    {
        return None;
    }
    let mut parts = core.split('.');
    let major = numeric_part(parts.next()?)?;
    let minor = numeric_part(parts.next()?)?;
    let patch = numeric_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        pre: pre.map(str::to_string),
    })
}

// A release tag goes into installer URLs and asset names. Reject invalid
// build metadata and numeric pre-release identifiers before using it there.
fn release_version(text: &str) -> Option<Version> {
    let version = parse_version(text)?;
    if let Some((_, metadata)) = text.split_once('+')
        && !metadata.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return None;
    }
    if let Some(pre) = &version.pre
        && pre.split('.').any(|part| {
            part.len() > 1 && part.starts_with('0') && part.bytes().all(|b| b.is_ascii_digit())
        })
    {
        return None;
    }
    Some(version)
}

/// Whether `latest` is a release newer than `current` — both parsed as
/// versions, so `0.10.0` beats `0.9.0` and a build ahead of the last release
/// (a dev checkout) is never told to update. Unparseable input on either
/// side is `false`: a check that cannot be read must not nag.
#[must_use]
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// The version a release page's URL names — GitHub answers
/// `/releases/latest` with a redirect to `/releases/tag/vX.Y.Z`, and this
/// reads the tag off wherever that redirect ended, ignoring a query string
/// or fragment. `None` for a URL that is not a versioned release page.
#[must_use]
pub fn version_from_release_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let tag = path.rsplit_once("/releases/tag/")?.1.trim_end_matches('/');
    parse_version(tag)?;
    Some(tag.strip_prefix('v').unwrap_or(tag).to_string())
}

/// Whether a check is due: none has run on `today` (the boundary's UTC
/// date, `YYYY-MM-DD`). Attempts, not successes — see [`UpdateFile::record_check`].
#[must_use]
pub fn should_check(file: &UpdateFile, today: &str) -> bool {
    file.last_check_day.as_deref() != Some(today)
}

/// The version the card should announce, if any: the newest known release
/// is newer than `current` and the card has not been shown `today`.
#[must_use]
pub fn notice_due(file: &UpdateFile, current: &str, today: &str) -> Option<String> {
    let latest = file.latest.as_deref()?;
    if file.notice_day.as_deref() == Some(today) || !is_newer(current, latest) {
        return None;
    }
    Some(latest.to_string())
}

fn trimmed(repo: &str) -> &str {
    repo.trim_end_matches('/')
}

fn strip_git_suffix(repo: &str) -> &str {
    let trimmed = trimmed(repo);
    trimmed.strip_suffix(".git").unwrap_or(trimmed)
}

/// The URL whose redirect names the newest release: `{repo}/releases/latest`.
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

/// The repository's release **feed**: `{repo}/releases.atom`. Every channel
/// reads this instead of GitHub's REST API, which answers 60 unauthenticated
/// requests an hour per address — a shared office or a run of local test
/// invocations exhausts that, and the check then fails for everyone behind the
/// same NAT. The feed is a plain page: no key, no quota.
#[must_use]
pub fn releases_feed_url(repo: &str) -> String {
    format!("{}/releases.atom", trimmed(repo))
}

/// One release's asset: `{repo}/releases/download/{tag}/{asset}` — what the
/// installer downloads, and what a `HEAD` probe asks about without fetching it.
#[must_use]
pub fn release_asset_url(repo: &str, tag: &str, asset: &str) -> String {
    format!("{}/releases/download/{tag}/{asset}", trimmed(repo))
}

/// The archive a release must carry for this platform: the same stem
/// `package_dist` writes and `install.sh` downloads.
#[must_use]
pub fn release_archive(tag: &str, target: &str) -> String {
    format!("{}-{tag}-{target}.tar.gz", APP_NAME.to_ascii_lowercase())
}

/// The release tags a feed names, newest first, as GitHub orders them.
///
/// The feed is Atom: one `<entry>` per release, each with a
/// `<link href="…/releases/tag/vX.Y.Z">`. A hand-rolled scan is deliberate —
/// the body is one field per entry, and an XML dependency for that would be a
/// whole parser to read a URL (`docs/architecture/memory.md`). Entries that
/// link anywhere else (the `compare/…` links GitHub also emits) are skipped,
/// and so is a body that is not the feed at all.
#[must_use]
pub fn tags_from_feed(feed: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for entry in feed.split("<entry>").skip(1) {
        let entry = entry.split("</entry>").next().unwrap_or_default();
        for href in entry.split("href=\"").skip(1) {
            let href = href.split('"').next().unwrap_or_default();
            if let Some(tag) = href.rsplit_once("/releases/tag/").map(|(_, tag)| tag) {
                let tag = tag.trim_end_matches('/');
                if parse_version(tag).is_some() && !tags.iter().any(|seen| seen == tag) {
                    tags.push(tag.to_string());
                }
                break;
            }
        }
    }
    tags
}

/// The tags a channel would climb to, **oldest first**: newer than `current`,
/// accepted by `channel`, and ordered so a caller walking the list upward
/// reaches the newest accepted release last. Latest never reaches here — it
/// reads its one-page redirect instead ([`fetch_latest`]).
fn preview_candidates(tags: &[&str], current: &str, channel: UpdateChannel) -> Vec<String> {
    let Some(current) = parse_version(current) else {
        return Vec::new();
    };
    let mut candidates: Vec<(Version, String)> = tags
        .iter()
        .filter_map(|tag| {
            let version = release_version(tag.strip_prefix('v').unwrap_or(tag))?;
            if !channel.accepts(&version) || version <= current {
                return None;
            }
            Some((version, tag.strip_prefix('v').unwrap_or(tag).to_string()))
        })
        .collect();
    candidates.sort_by(|(a, _), (b, _)| a.cmp(b));
    candidates.into_iter().map(|(_, bare)| bare).collect()
}

/// Where the one-line installer is fetched from. This project's own repository
/// uses its short public host ([`INSTALLER_HOST`]); a fork keeps GitHub's raw
/// host, because its Worker does not exist; any other base — a stand-in
/// server — serves it beside its releases at `{base}/install.sh`.
#[must_use]
pub fn installer_url(repo: &str) -> String {
    let repo = trimmed(repo);
    let normalized = strip_git_suffix(repo);
    if normalized.eq_ignore_ascii_case(strip_git_suffix(DEFAULT_REPO_URL)) {
        return format!("{INSTALLER_HOST}/{INSTALLER_FILE}");
    }
    match normalized.strip_prefix("https://github.com/") {
        Some(slug) => {
            format!("https://raw.githubusercontent.com/{slug}/{INSTALLER_BRANCH}/{INSTALLER_FILE}")
        }
        None => format!("{repo}/{INSTALLER_FILE}"),
    }
}

/// What the environment says about the check for this run, given the raw
/// value of [`UPDATE_ENV`] (`None` when unset): `0`/`false`/`no`/`off` is
/// `Some(false)`, any other set value `Some(true)`, unset `None` — defer to
/// the file's `enabled`. Seeds the `/settings` row; never written back.
#[must_use]
pub fn enabled_by_env(value: Option<&str>) -> Option<bool> {
    value.map(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

/// The card's text (`ui::update_notice_lines` frames and wraps it): both
/// versions, the release page, `command` — what updates this install,
/// [`update_command`] — and the opt-out. Inline markdown marks the labels
/// and commands; the blank line separates the news from the opt-out, the
/// notice card's shape.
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

/// Whether an executable sits in a `cargo` build directory —
/// `target/{profile}/` or `target/{triple}/{profile}/`, for each profile this
/// crate builds in: `debug`, `release` and `dist`, the one a release ships
/// (`docs/ops/binary-size.md`) — which is a checkout, not an install:
/// `zeroth update` refuses to overwrite one with a release binary and
/// points at `git pull && cargo build`.
#[must_use]
pub fn is_cargo_build_dir(exe: &Path) -> bool {
    let is =
        |dir: Option<&Path>, name: &str| dir.and_then(Path::file_name).is_some_and(|n| n == name);
    let profile = exe.parent();
    if !["debug", "release", "dist"]
        .into_iter()
        .any(|name| is(profile, name))
    {
        return false;
    }
    let above = profile.and_then(Path::parent);
    is(above, "target") || is(above.and_then(Path::parent), "target")
}

/// Whether a fetched body is the one-line installer rather than whatever a
/// captive portal or an error page served with a `200`: the shebang, the
/// closing `main "$@"` call, and the variable `zeroth update` hands it.
#[must_use]
pub fn looks_like_installer(text: &str) -> bool {
    text.starts_with("#!/bin/sh")
        && text.contains("\nmain \"$@\"")
        && text.contains("ZEROTH_INSTALL_DIR")
}

/// Fetch the one-line installer's text from [`installer_url`] — the
/// boundary function `zeroth update` calls before running it from a
/// file. A body that does not [`looks_like_installer`] is refused: `sh`
/// would run an HTML page as a script and exit 0.
///
/// # Errors
/// The transport error, a non-`2xx` answer, or a body that is not the
/// installer, as text.
pub fn fetch_installer(repo: &str, current_version: &str) -> Result<String, String> {
    let url = installer_url(repo);
    // An **ephemeral** client, not the cached provider one: this request runs
    // once a day, and a cached client keeps reqwest's runtime thread alive for
    // the whole session (measured: the only idle wakeup source —
    // `docs/ops/startup.md`). Dropped here, the thread goes with it.
    let client = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&url)
        .header(
            "user-agent",
            zeroth_model::types::user_agent(current_version),
        )
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{url} answered {status}"));
    }
    let text = response.text().map_err(|e| e.to_string())?;
    if !looks_like_installer(&text) {
        return Err(format!("{url} did not serve the installer"));
    }
    Ok(text)
}

/// Ask the repository for its newest release — the boundary function the
/// worker thread (and `zeroth update`) calls. One `HEAD` request to
/// [`latest_url`], following GitHub's redirect to the release's page and
/// reading the tag off where it landed: no API (so no rate limit), no body,
/// no identifier beyond the `zeroth/{version}` user agent every request
/// carries. Rides the shared cached client (`llm::http_client`), so the
/// check adds no second connection pool to a process that idles all day.
///
/// # Errors
/// The transport error, a non-`2xx` answer (a repository with no release
/// yet answers 404), or a final URL that names no version, as text.
pub fn fetch_latest(repo: &str, current_version: &str) -> Result<String, String> {
    let url = latest_url(repo);
    // An **ephemeral** client, not the cached provider one: this request runs
    // once a day, and a cached client keeps reqwest's runtime thread alive for
    // the whole session (measured: the only idle wakeup source —
    // `docs/ops/startup.md`). Dropped here, the thread goes with it.
    let client = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|e| e.to_string())?;
    let response = client
        .head(&url)
        .header(
            "user-agent",
            zeroth_model::types::user_agent(current_version),
        )
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{url} answered {status}"));
    }
    let landed = response.url().as_str();
    version_from_release_url(landed)
        .filter(|version| UpdateChannel::Latest.accepts_version(version))
        .ok_or_else(|| format!("no stable release tag in {landed}"))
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
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let tag = &release.tag_name;
            let bare = tag.strip_prefix('v')?;
            if !bare.starts_with(|ch: char| ch.is_ascii_digit()) {
                return None;
            }
            let version = release_version(bare)?;
            if release.prerelease != version.pre.is_some() || !channel.accepts(&version) {
                return None;
            }
            let archive = format!("{}-{tag}-{target}.tar.gz", APP_NAME.to_ascii_lowercase());
            let has_asset = |name: &str| release.assets.iter().any(|asset| asset.name == name);
            (has_asset(&archive) && has_asset("SHA256SUMS")).then_some((version, bare))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, bare)| bare.to_string())
}

/// The release-list URL for an **explicitly configured** API base, or `None`
/// when the caller did not set one.
///
/// `None` is the normal case and means "use the public feed and `HEAD`"
/// ([`fetch_channel`]), never `api.github.com`: its 60-unauthorized-requests-
/// an-hour ceiling is shared by every machine behind one address, so a
/// default that reads it fails for whole offices at a time.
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
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    let (owner, repo) = path
        .split_once('/')
        .filter(|(owner, repo)| valid(owner) && valid(repo))
        .ok_or_else(|| "update repository must name one owner/repository".to_string())?;
    Ok(Some(format!(
        "{}/repos/{owner}/{repo}/releases?per_page=100",
        trimmed(base)
    )))
}

fn current_asset_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        _ => None,
    }
}

/// Resolve a release for the selected channel. Latest keeps its cheap HEAD
/// request; early-access channels read GitHub's published release list.
/// Neither path installs anything.
///
/// # Errors
/// Transport, invalid release data, or no eligible release/archive for the platform.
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
        // An explicit API base — a mirror or a fixture — keeps the JSON path:
        // it is the caller's own server, so its quota is the caller's business.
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
    let candidates = preview_candidates(
        &tags.iter().map(String::as_str).collect::<Vec<_>>(),
        current,
        channel,
    );
    if candidates.is_empty() {
        // Nothing newer: "you are up to date", not a failure. Answering with
        // the running version keeps `is_newer` false for every caller, and
        // lets the notice path record it the way the stable path does.
        return Ok(current.to_string());
    }
    // Walk upward and stop at the newest tag whose archive this platform can
    // actually install: a `HEAD` per tag, which GitHub answers from the
    // release's own download route and does not count against the API quota.
    for tag in candidates.iter().rev() {
        let archive = release_archive(&format!("v{tag}"), target);
        let asset = release_asset_url(repo, &format!("v{tag}"), &archive);
        if probe_asset(&asset, current)? {
            return Ok(tag.clone());
        }
    }
    Err(format!(
        "no {} release with a {target} archive in the release feed",
        channel.name()
    ))
}

/// The REST path for an **explicitly configured** API base (a mirror or the
/// smoke suite's fixture). The public GitHub API is never used here: it answers
/// 60 unauthenticated requests an hour per address, which [`fetch_channel`]'s
/// feed-and-`HEAD` path avoids.
fn fetch_channel_api(current: &str, channel: UpdateChannel, url: &str) -> Result<String, String> {
    let target = current_asset_target().ok_or("no release archive for this platform")?;
    let body = fetch_body(url, current)?;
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
    let client = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let response = client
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

/// Whether a release asset exists: one `HEAD`, following GitHub's redirect to
/// the archive's storage host. A `404` is a release without this platform's
/// archive (a normal answer, not a failure); anything else non-`2xx` — a
/// rate-limited mirror, a captive portal — is reported.
fn probe_asset(url: &str, current: &str) -> Result<bool, String> {
    let client = zeroth_providers::util::ephemeral_client(zeroth_providers::openai::NET_OP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let response = client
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
    fn update_channel_follows_the_build_unless_explicitly_overridden() {
        assert_eq!(
            UpdateChannel::resolve("0.26.0", None),
            Ok(UpdateChannel::Latest)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0-rc.2", None),
            Ok(UpdateChannel::Rc)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0-nightly.3", None),
            Ok(UpdateChannel::Dev)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0-unknown", None),
            Ok(UpdateChannel::Latest)
        );
        // 公开名是 latest / rc / dev；旧构建打印过的 stable / preview 仍被接受，
        // 免得一个过期的 ZEROTH_UPDATE_CHANNEL 直接把运行弄失败。
        assert_eq!(
            UpdateChannel::resolve("0.26.0-dev.3", Some("latest")),
            Ok(UpdateChannel::Latest)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0-dev.3", Some("stable")),
            Ok(UpdateChannel::Latest)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0", Some("rc")),
            Ok(UpdateChannel::Rc)
        );
        assert_eq!(
            UpdateChannel::resolve("0.26.0", Some("preview")),
            Ok(UpdateChannel::Rc)
        );
        assert!(UpdateChannel::resolve("0.26.0", Some("typo")).is_err());
        assert_eq!(UpdateChannel::Latest.name(), "latest");
        assert_eq!(UpdateChannel::Rc.name(), "rc");
        assert_ne!(
            UpdateChannel::Rc.cache_filename(),
            UpdateChannel::Dev.cache_filename()
        );
    }

    #[test]
    fn dated_prereleases_sort_across_builds_days_and_channels() {
        for (older, newer) in [
            ("0.27.0-dev.20261203.2", "0.27.0-dev.20261203.10"),
            ("0.27.0-dev.20261203.99", "0.27.0-dev.20261204.1"),
            ("0.27.0-rc.20261203.2", "0.27.0-rc.20261203.10"),
            ("0.27.0-dev.20261204.99", "0.27.0-rc.20261203.1"),
            ("0.27.0-rc.20261203.10", "0.27.0"),
            ("0.27.0", "0.27.1"),
        ] {
            assert!(is_newer(older, newer), "{newer} should supersede {older}");
            assert!(!is_newer(newer, older));
        }
        assert!(release_version("0.27.0-dev.20261203.01").is_none());
    }

    #[test]
    fn release_selection_filters_channels_drafts_tags_and_target_assets() {
        const TARGET: &str = "x86_64-unknown-linux-gnu";
        fn release(tag: &str, prerelease: bool, draft: bool, usable: bool) -> ListedRelease {
            let mut assets = vec![ListedAsset {
                name: format!("zeroth-{tag}-{TARGET}.tar.gz"),
            }];
            if usable {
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
        assert_eq!(
            pick(UpdateChannel::Latest, TARGET).as_deref(),
            Some("0.25.9")
        );
        assert_eq!(
            pick(UpdateChannel::Rc, TARGET).as_deref(),
            Some("0.26.0-rc.10")
        );
        assert_eq!(
            pick(UpdateChannel::Dev, TARGET).as_deref(),
            Some("0.27.0-dev.7")
        );
        assert_eq!(pick(UpdateChannel::Dev, "aarch64-apple-darwin"), None);
        assert!(!is_newer("0.28.0-dev.1", "0.27.0-dev.7"));
    }

    #[test]
    fn the_rest_path_needs_an_explicit_api_base_and_never_defaults_to_githubs() {
        // No configured base: the caller gets the feed path, *not* a request
        // to api.github.com and its 60/hour unauthenticated ceiling.
        assert_eq!(
            releases_api_url("https://github.com/example/zeroth/", None),
            Ok(None)
        );
        assert_eq!(
            releases_api_url("https://github.com/example/zeroth/", Some("  ")),
            Ok(None)
        );
        // A configured base is the caller's own server, so its quota is
        // theirs to spend; the repository still has to name owner/repo.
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
    fn the_feed_url_is_the_repositorys_release_notes_page() {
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
        let v = parse_version("0.1.0").expect("plain");
        assert_eq!((v.major, v.minor, v.patch), (0, 1, 0));
        assert!(v.pre.is_none());
        assert_eq!(
            parse_version("v0.1.0"),
            parse_version("0.1.0"),
            "the tag's v is noise"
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
    fn a_pre_release_is_older_than_its_release_and_orders_by_identifier() {
        let v = |s: &str| parse_version(s).unwrap();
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
    fn is_newer_compares_semver_not_strings() {
        assert!(
            is_newer("0.9.0", "0.10.0"),
            "0.10 > 0.9 as numbers, not as text"
        );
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
        assert!(!is_newer("garbage", "0.2.0"), "…and never a baseline");
    }

    #[test]
    fn the_release_tag_is_read_off_the_redirects_final_url() {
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
        for url in [
            "https://github.com/yxxbc/zeroth/releases",
            "https://github.com/yxxbc/zeroth/releases/latest",
            "https://github.com/yxxbc/zeroth/releases/tag/nightly",
            "https://github.com/yxxbc/zeroth/releases/tag/",
            "",
        ] {
            assert_eq!(version_from_release_url(url), None, "{url:?}");
        }
    }

    #[test]
    fn a_check_is_due_once_per_utc_day() {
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
    fn the_notice_is_due_when_a_newer_release_is_known_and_not_shown_today() {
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
            "shown today already"
        );
        assert_eq!(
            notice_due(&file, "0.1.0", "2026-09-13"),
            Some("0.2.0".to_string()),
            "once a day, not once ever — the user still has not updated"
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
        assert_eq!(UpdateFile::parse(""), UpdateFile::default());
        assert_eq!(UpdateFile::parse("{not json"), UpdateFile::default());
        assert_eq!(
            UpdateFile::parse(r#"{"enabled": "yes"}"#),
            UpdateFile::default(),
            "wrong type"
        );
        let partial = UpdateFile::parse(r#"{"latest": "0.2.0"}"#);
        assert!(partial.enabled && partial.latest.as_deref() == Some("0.2.0"));
    }

    #[test]
    fn urls_are_built_off_the_repository() {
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
        for off in ["0", "false", "no", "off", " OFF "] {
            assert_eq!(enabled_by_env(Some(off)), Some(false), "{off:?}");
        }
        for on in ["1", "true", "yes", "", "anything"] {
            assert_eq!(enabled_by_env(Some(on)), Some(true), "{on:?}");
        }
    }

    #[test]
    fn the_notice_names_both_versions_the_release_page_the_command_and_the_opt_out() {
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
        for fake in [
            "",
            "<!DOCTYPE html><html>captive portal</html>",
            "#!/bin/sh\necho hi\n",
            "404: Not Found",
        ] {
            assert!(!looks_like_installer(fake), "{fake:?}");
        }
    }

    #[test]
    fn a_cargo_build_dir_is_recognised() {
        for dev in [
            "/home/u/src/zeroth/target/debug/zeroth",
            "/home/u/src/zeroth/target/release/zeroth",
            "/home/u/src/zeroth/target/x86_64-unknown-linux-gnu/release/zeroth",
            "target/debug/zeroth",
            // The shipped build's own profile (docs/ops/binary-size.md):
            // `cargo build --profile dist`, and the per-target shape
            // `scripts/release.sh build` leaves.
            "/home/u/src/zeroth/target/dist/zeroth",
            "/home/u/src/zeroth/target/aarch64-unknown-linux-gnu/dist/zeroth",
        ] {
            assert!(is_cargo_build_dir(Path::new(dev)), "{dev}");
        }
        for installed in [
            "/home/u/.local/bin/zeroth",
            "/usr/local/bin/zeroth",
            "/home/u/.cargo/bin/zeroth",
            "/home/u/target-practice/zeroth",
            "/home/u/target/zeroth",
            // A directory merely named like a profile, outside a `target/`.
            "/home/u/dist/zeroth",
            "/opt/zeroth/dist/zeroth",
        ] {
            assert!(!is_cargo_build_dir(Path::new(installed)), "{installed}");
        }
    }

    #[test]
    fn a_package_manager_install_is_known_by_where_it_unpacked_the_binary() {
        for (exe, manager) in [
            // npm nests the platform package under the launcher, wherever
            // the global prefix is: a system Node, nvm, Homebrew.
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
            // bun's global packages live under ~/.bun.
            (
                "/home/u/.bun/install/global/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Bun,
            ),
            // Yarn classic's under its global directory.
            (
                "/home/u/.config/yarn/global/node_modules/@yxxbc/zeroth-linux-x64/bin/zeroth",
                PackageManager::Yarn,
            ),
        ] {
            assert_eq!(package_manager(Path::new(exe)), Some(manager), "{exe}");
        }
        for unmanaged in [
            "/home/u/.local/bin/zeroth",
            "/usr/bin/zeroth",
            "/home/u/src/zeroth/target/release/zeroth",
            // A directory merely named like one is not one.
            "/home/u/node_modules_backup/zeroth",
            "/home/u/.pnpm/zeroth",
            "/home/u/.bun/bin/zeroth",
        ] {
            assert_eq!(package_manager(Path::new(unmanaged)), None, "{unmanaged}");
        }
    }

    #[test]
    fn each_package_manager_updates_its_own_install() {
        assert_eq!(update_command(None), "zeroth update");
        for (manager, name, command) in [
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
        ] {
            assert_eq!(manager.name(), name);
            assert_eq!(update_command(Some(manager)), command);
        }
    }

    #[test]
    fn the_notice_speaks_the_active_language() {
        let text = zeroth_state::i18n::with_lang(zeroth_state::i18n::Lang::Zh, || {
            notice("0.1.0", "0.2.0", DEFAULT_REPO_URL, &update_command(None))
        });
        assert!(text.contains("已发布"), "{text}");
        assert!(text.contains("v0.2.0") && text.contains("v0.1.0"), "{text}");
        assert!(text.contains("**更新**"), "{text}");
    }

    #[test]
    fn the_notice_names_the_command_that_updates_this_install() {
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

    // --- the feed + HEAD path (no REST API, so no 60/hour limit) ---

    #[test]
    fn tags_come_from_the_release_feed_in_published_order() {
        // GitHub's releases.atom carries the ten newest releases, newest
        // first. Only entries linked to a /releases/tag/ page are releases —
        // the feed's own channel header is not a tag.
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Release notes from Zeroth</title>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/o/r/releases/tag/v0.28.0-rc.20261204.1"/>
    <title>v0.28.0-rc.20261204.1</title>
  </entry>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/o/r/releases/tag/v0.27.1"/>
    <title>v0.27.1</title>
  </entry>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/o/r/compare/v0.27.0...v0.27.1"/>
    <title>not a release</title>
  </entry>
</feed>"#;
        assert_eq!(
            tags_from_feed(feed),
            vec!["v0.28.0-rc.20261204.1".to_string(), "v0.27.1".to_string()]
        );
        assert!(tags_from_feed("<html>a sign-in page</html>").is_empty());
    }

    #[test]
    fn the_candidates_are_newer_tags_the_channel_accepts_in_version_order() {
        // Newest first matters: the walk stops at the first tag whose archive
        // exists, so a candidate no release ever carried must not hide the
        // one below it.
        let tags = [
            "v0.30.0-experimental.1",
            "v0.29.0-rc.2",
            "v0.28.0-rc.9",
            "v0.27.1",
            "v0.28.0",
            "backup/pre-merge",
            "v0.31.0-rc.01",
        ];
        assert_eq!(
            preview_candidates(&tags, "0.27.1", UpdateChannel::Rc),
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
    fn the_asset_probe_asks_for_the_archive_and_its_checksums() {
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
        assert_eq!(
            UpdateChannel::from_name("PREVIEW"),
            Some(UpdateChannel::Rc)
        );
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
