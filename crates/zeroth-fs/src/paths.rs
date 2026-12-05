//! The base crate's home-directory seam. `zeroth-model` owns the app-level
//! `config_home`, but this crate sits below it and still needs `~` for the
//! project-document lookup; the two rules agree (`HOME` on Unix,
//! `USERPROFILE` on Windows).

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home directory, or `None` when neither variable is set.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// The pure form: the platform's own variable first, the other as a fallback.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_variable_is_no_home() {
        assert_eq!(home_dir_from(None, None), None);
    }

    #[test]
    fn the_platform_variable_wins() {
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
