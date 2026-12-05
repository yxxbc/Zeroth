//! File-type glyphs for a **path** shown on its own row — a one-character
//! devicon (from [`devicons`]) in front of the path, with an ASCII fallback for
//! a terminal that does not have a Nerd Font installed
//! (`docs/ui/links.md` *File paths*).
//!
//! Pure: a path in, a glyph and a colour out. Detection is a pure function of
//! the environment (`ZEROTH_NERD_FONT`, then the terminal name), so a capture
//! and a screen agree and the tables are unit-tested.

/// What a path's mark is drawn from: the filetype glyph a Nerd Font renders, or
/// the ASCII stand-in a plain terminal reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// The devicons filetype glyph — one Nerd Font private-use character.
    Icon(char),
    /// A plain ASCII mark: `▸` for a file, `▾` for a directory.
    Plain(char),
}

impl Glyph {
    /// The character to paint. A devicons glyph and the ASCII stand-in are both
    /// single-width; the caller measures through `cols` regardless.
    #[must_use]
    pub const fn char(self) -> char {
        match self {
            Self::Icon(c) | Self::Plain(c) => c,
        }
    }
}

/// Whether to use Nerd Font glyphs: `ZEROTH_NERD_FONT` wins when set (`1`/`true`
/// on, `0`/`false` off), else the terminal name decides — the terminals that
/// ship or commonly configure a Nerd Font get glyphs, everything else the
/// ASCII fallback. Pure over the four values so the precedence is unit-tested
/// without touching the process environment.
#[must_use]
pub fn nerd_font(explicit: Option<&str>, term: Option<&str>, term_program: Option<&str>) -> bool {
    if let Some(value) = explicit {
        let value = value.trim().to_ascii_lowercase();
        match value.as_str() {
            "" => {}
            "0" | "false" | "no" | "off" => return false,
            _ => return true,
        }
    }
    let haystack = [term, term_program]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    ["kitty", "wezterm", "ghostty", "alacritty", "foot", "iterm"]
        .iter()
        .any(|name| haystack.contains(name))
}

/// [`nerd_font`] over this process's environment — the boundary's entry point.
#[must_use]
pub fn nerd_font_detected() -> bool {
    nerd_font(
        std::env::var("ZEROTH_NERD_FONT").ok().as_deref(),
        std::env::var("TERM").ok().as_deref(),
        std::env::var("TERM_PROGRAM").ok().as_deref(),
    )
}

/// The mark for `path`, a file or a directory, under the active detection.
#[must_use]
pub fn glyph(path: &str) -> Glyph {
    glyph_with(path, nerd_font_detected())
}

/// [`glyph`] with the Nerd Font decision supplied — the pure half.
#[must_use]
pub fn glyph_with(path: &str, nerd: bool) -> Glyph {
    let is_dir = path.ends_with('/') || std::path::Path::new(path).is_dir();
    if nerd {
        let icon = devicons::FileIcon::from(path);
        Glyph::Icon(icon.icon)
    } else if is_dir {
        Glyph::Plain('▾')
    } else {
        Glyph::Plain('▸')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explicit_gate_wins_over_the_terminal_name() {
        assert!(!nerd_font(Some("0"), Some("xterm-kitty"), None));
        assert!(nerd_font(Some("1"), Some("dumb"), None));
        assert!(!nerd_font(Some("false"), Some("wezterm"), None));
    }

    #[test]
    fn a_known_terminal_suggests_a_nerd_font() {
        assert!(nerd_font(None, Some("xterm-kitty"), None));
        assert!(nerd_font(None, None, Some("WezTerm")));
        assert!(nerd_font(None, Some("xterm-ghostty"), None));
        assert!(!nerd_font(None, Some("xterm-256color"), None));
        assert!(!nerd_font(None, None, None));
    }

    #[test]
    fn the_ascii_fallback_distinguishes_file_and_directory() {
        assert_eq!(glyph_with("src/main.rs", false), Glyph::Plain('▸'));
        assert_eq!(
            glyph_with("/tmp/nope-dir-does-not-exist/", false),
            Glyph::Plain('▾')
        );
    }

    #[test]
    fn a_known_file_type_wears_its_own_glyph() {
        // The devicons tables give a Rust file its own mark; two arbitrary
        // file names do not collapse to the same character.
        let rust = glyph_with("main.rs", true);
        let toml = glyph_with("Cargo.toml", true);
        assert_ne!(rust, toml);
        if let Glyph::Icon(c) = rust {
            assert!(!c.is_ascii(), "a devicon is a Nerd Font private-use glyph");
        } else {
            panic!("a Nerd Font glyph was expected");
        }
    }
}
