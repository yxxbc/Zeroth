//! DEC line-drawing (`docs/tools/interactive-shell.md`): the one character set
//! interactive programs still switch into, because a box-drawn UI cannot be
//! drawn with plain ASCII on a terminal nobody told is UTF-8.
//!
//! The switch is `ESC ( 0` for G0 (or `ESC ) 0` to park the set in G1), and
//! the letters `l q q k` then mean `┌ ─ ─ ┐`. ncurses programs (`nano`,
//! `htop`), S-Lang ones (`mc`, `whiptail`) and `pstree` all do this; G1 is
//! reached with SO (`0x0E`) and left with SI (`0x0F`). One [`Charsets`] per
//! parser tracks the designations and the shift, so both the transcript and
//! the screen show boxes instead of rows of `q`s.
//!
//! Pure: the parsers that meet the bytes call in.

/// What a G0 or G1 slot is designated to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Slot {
    /// ASCII, and every national variant taken as ASCII — nothing uses them.
    #[default]
    Plain,
    /// DEC Special Graphics, the line-drawing set.
    Drawing,
}

/// Which slot holds what, and whether G1 is shifted in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Charsets {
    g0: Slot,
    g1: Slot,
    /// SO selects G1; SI selects G0 again.
    g1_selected: bool,
}

impl Charsets {
    /// A designation: `ESC` + `intermediate` + `final_byte`. `(0` and `)0`
    /// select the drawing set into G0 and G1; any other final byte is text.
    /// Other intermediates are not designations at all.
    pub fn designate(&mut self, intermediate: u8, final_byte: u8) -> bool {
        let slot = if final_byte == b'0' {
            Slot::Drawing
        } else {
            Slot::Plain
        };
        match intermediate {
            b'(' => self.g0 = slot,
            b')' => self.g1 = slot,
            _ => return false,
        }
        true
    }

    /// SO (`0x0E`) and SI (`0x0F`) are the only controls this state owns.
    pub fn execute(&mut self, byte: u8) -> bool {
        match byte {
            0x0E => self.g1_selected = true,
            0x0F => self.g1_selected = false,
            _ => return false,
        }
        true
    }

    /// The character as the selected set renders it.
    #[must_use]
    pub fn map(&self, c: char) -> char {
        if self.translates() {
            dec_graphics(c)
        } else {
            c
        }
    }

    /// Is the drawing set the one in effect?
    #[must_use]
    pub fn translates(&self) -> bool {
        let active = if self.g1_selected { self.g1 } else { self.g0 };
        active == Slot::Drawing
    }
}

/// The Unicode a DEC Special Graphics character stands for — xterm's table
/// for `0x5F..=0x7E`. Anything outside it is itself.
#[must_use]
pub fn dec_graphics(c: char) -> char {
    match c {
        '_' => ' ',
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(chars: &str) -> String {
        chars.chars().map(dec_graphics).collect()
    }

    #[test]
    fn the_box_corners_and_lines_come_out_right() {
        assert_eq!(drawn("lqkxmjtuvwn"), "┌─┐│└┘├┤┴┬┼");
        assert_eq!(drawn("_o s"), " ⎺ ⎽");
    }

    #[test]
    fn symbols_beyond_the_box_are_covered() {
        assert_eq!(drawn("`afgy{|}~z"), "◆▒°±≤π≠£·≥");
    }

    #[test]
    fn ordinary_characters_are_untouched() {
        for c in ['A', 'Z', '0', ' ', '^', 'é', '─'] {
            assert_eq!(dec_graphics(c), c, "{c:?}");
        }
    }

    #[test]
    fn g0_drawing_lasts_until_ascii_is_designated_back() {
        let mut sets = Charsets::default();
        assert_eq!(sets.map('q'), 'q');
        assert!(sets.designate(b'(', b'0'));
        assert_eq!(sets.map('q'), '─');
        assert!(sets.designate(b'(', b'B'));
        assert_eq!(sets.map('q'), 'q');
    }

    #[test]
    fn a_g1_set_only_shows_while_so_is_in_effect() {
        let mut sets = Charsets::default();
        assert!(sets.designate(b')', b'0'));
        assert_eq!(sets.map('x'), 'x');
        assert!(sets.execute(0x0E));
        assert_eq!(sets.map('x'), '│');
        assert!(sets.execute(0x0F));
        assert_eq!(sets.map('x'), 'x');
    }

    #[test]
    fn translation_is_reported_exactly_when_it_happens() {
        let mut sets = Charsets::default();
        assert!(!sets.translates());
        sets.designate(b')', b'0');
        assert!(!sets.translates(), "parked, not selected");
        sets.execute(0x0E);
        assert!(sets.translates());
        sets.execute(0x0F);
        assert!(!sets.translates());
        sets.designate(b'(', b'0');
        assert!(sets.translates());
    }

    #[test]
    fn only_designations_and_so_si_are_recognised() {
        let mut sets = Charsets::default();
        assert!(!sets.designate(b'#', b'8'), "DECALN");
        assert!(!sets.execute(b'\n'));
        assert!(sets.designate(b'(', b'A'), "a national set is a set");
        assert_eq!(sets.map('q'), 'q', "but reads as text");
    }
}
