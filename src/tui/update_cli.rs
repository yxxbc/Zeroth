//! The `update` subcommand boundary (`docs/ops/update.md`): `zeroth update`
//! asks the repository for its newest release and, when it is newer than
//! this binary, fetches the one-line installer and runs it over this
//! binary's own directory. Run by [`super::startup::resolve_cli`] in cooked
//! mode — before the tokio runtime and the terminal, like every other CLI
//! resolution (`docs/cli/cli.md`).
//!
//! The decisions are the pure `update` module's; this file resolves the
//! executable's own path, prints, and hands the installer its variables:
//! `ZEROTH_INSTALL_DIR` (this binary's directory, so the update lands
//! over the binary that asked for it), `ZEROTH_VERSION` (the release
//! just resolved, so the two halves cannot disagree about which version is
//! newest) and `ZEROTH_INSTALL_BASE_URL` (the same repository the check
//! read, so a fork or a stand-in server serves both). The script is fetched
//! here and run from a file rather than piped: a fetch that fails must fail
//! loudly, and `sh` reading an empty pipe exits 0.
//!
//! `ZEROTH_UPDATE_CHECK=0` silences the *automatic* check; an explicit
//! `zeroth update` is the user's own request and runs regardless.

use std::io::Write;
use std::process::Command;

use zeroth::update;

use super::config;

/// Run the subcommand and return the process exit code: `0` when this binary
/// is already the newest release or the installer finished, `1` when the
/// check, the fetch or the install could not be done — or when this binary
/// is a `cargo` build directory's, which is a checkout to `git pull`, not an
/// install to overwrite, or a package manager's under `node_modules`, which
/// that manager updates. The installer's own output is the
/// progress report.
pub(crate) fn run(explicit_channel: Option<update::UpdateChannel>) -> i32 {
    let bin = env!("CARGO_PKG_NAME");
    let current = env!("CARGO_PKG_VERSION");
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!(
                "{}",
                zeroth::i18n::tui::update_cannot_locate(bin, &err.to_string())
            );
            return 1;
        }
    };
    if update::is_cargo_build_dir(&exe) {
        eprintln!(
            "{}",
            zeroth::i18n::tui::update_cargo_build(bin, &exe.display().to_string())
        );
        return 1;
    }
    if let Some(manager) = update::package_manager(&exe) {
        let name = manager.name();
        eprintln!(
            "{}",
            zeroth::i18n::tui::update_package_manager(
                bin,
                name,
                &exe.display().to_string(),
                &update::update_command(Some(manager)),
            )
        );
        return 1;
    }
    let Some(dir) = exe.parent() else {
        eprintln!(
            "{}",
            zeroth::i18n::tui::update_no_parent(bin, &exe.display().to_string())
        );
        return 1;
    };
    let repo = config::update_repo_url();
    let channel = match explicit_channel.map_or_else(config::update_channel, Ok) {
        Ok(channel) => channel,
        Err(err) => {
            eprintln!("{}", zeroth::i18n::tui::update_error(bin, err));
            return 1;
        }
    };
    println!(
        "{}",
        zeroth::i18n::tui::update_checking(&repo, channel.name())
    );
    let latest = match update::fetch_channel(
        &repo,
        current,
        channel,
        config::update_api_base().as_deref(),
    ) {
        Ok(latest) => latest,
        Err(err) => {
            eprintln!(
                "{}",
                zeroth::i18n::tui::update_check_failed(bin, &err.to_string())
            );
            return 1;
        }
    };
    if !update::is_newer(current, &latest) {
        println!("{}", zeroth::i18n::tui::update_newest(bin, current));
        return 0;
    }
    println!(
        "{}",
        zeroth::i18n::tui::update_available(bin, &latest, current, &dir.display().to_string())
    );
    let script = match update::fetch_installer(&repo, current) {
        Ok(script) => script,
        Err(err) => {
            eprintln!(
                "{}",
                zeroth::i18n::tui::update_fetch_installer_failed(bin, &err.to_string())
            );
            return 1;
        }
    };
    let mut file = match tempfile::Builder::new()
        .prefix("zeroth-install-")
        .suffix(".sh")
        .tempfile()
    {
        Ok(file) => file,
        Err(err) => {
            eprintln!(
                "{}",
                zeroth::i18n::tui::update_temp_write_failed(bin, &err.to_string())
            );
            return 1;
        }
    };
    if let Err(err) = file
        .write_all(script.as_bytes())
        .and_then(|()| file.flush())
    {
        eprintln!(
            "{}",
            zeroth::i18n::tui::update_temp_write_failed(bin, &err.to_string())
        );
        return 1;
    }
    let status = Command::new("sh")
        .arg(file.path())
        .env("ZEROTH_INSTALL_DIR", dir)
        .env("ZEROTH_VERSION", format!("v{latest}"))
        .env("ZEROTH_INSTALL_BASE_URL", &repo)
        .status();
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!(
                "{}",
                zeroth::i18n::tui::update_run_installer_failed(bin, &err.to_string())
            );
            1
        }
    }
}
