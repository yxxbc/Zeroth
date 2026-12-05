//! The per-user directory seam: one place that knows a home directory is
//! `HOME` on Unix and `USERPROFILE` on Windows, so a caller never spells a
//! Unix-only variable (`docs/architecture/workspace-crates.md`).
//!
//! The value is read once per call from the environment; the pure `_from`
//! forms make the precedence testable without mutating the process env.

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home directory, or `None` when the platform's variable is unset
/// (a sandbox, a container with no passwd entry).
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// Prefer the platform's own home variable, fall back to the other one (a
/// Windows shell that exports `HOME`, a Wine/Unix layer that exports
/// `USERPROFILE`).
#[must_use]
pub fn home_dir_from(home: Option<OsString>, profile: Option<OsString>) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        profile.or(home).map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        home.or(profile).map(PathBuf::from)
    }
}

/// The app's config home: `ZEROTH_CONFIG_DIR`, else `<home>/.zeroth`, else
/// `None` (no home and no override, so file persistence is disabled).
#[must_use]
pub fn config_home() -> Option<PathBuf> {
    config_home_from(std::env::var_os("ZEROTH_CONFIG_DIR"), home_dir())
}

/// The pure form of [`config_home`], for tests.
#[must_use]
pub fn config_home_from(override_dir: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        return Some(PathBuf::from(dir));
    }
    home.map(|home| home.join(".zeroth"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_override_wins_over_home() {
        let dir = config_home_from(
            Some(OsString::from("/tmp/zeroth")),
            Some(PathBuf::from("/home/u")),
        );
        assert_eq!(dir, Some(PathBuf::from("/tmp/zeroth")));
    }

    #[test]
    fn no_override_and_no_home_disables_persistence() {
        assert_eq!(config_home_from(None, None), None);
    }

    #[test]
    fn the_home_gets_the_dot_directory() {
        let dir = config_home_from(None, Some(PathBuf::from("/home/u")));
        assert_eq!(dir, Some(PathBuf::from("/home/u/.zeroth")));
    }

    #[test]
    fn the_platform_variable_is_preferred() {
        let home = Some(OsString::from("/home/u"));
        let profile = Some(OsString::from("C:\\Users\\u"));
        let picked = home_dir_from(home, profile);
        if cfg!(windows) {
            assert_eq!(picked, Some(PathBuf::from("C:\\Users\\u")));
        } else {
            assert_eq!(picked, Some(PathBuf::from("/home/u")));
        }
    }
}
