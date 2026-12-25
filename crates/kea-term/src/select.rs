//! What somebody selects: the text between two places, and where a word begins and ends.
//!
//! A row counts from the oldest one that the terminal has, and a column is the edge on the left of a cell. So a
//! place is between two characters, and the last one of a row is after its last cell.

use libghostty_vt_sys as ffi;

use crate::{Error, Format, Screen, Tracked, Wrapped, check, harmless};

/// These are not in a word, and several of them side by side are one of their own. The ones of Ghostty.
const BETWEEN_WORDS: &str = " \t'\"│`|:;,()[]{}<>$";

const ALL: ffi::PointTag::Type = ffi::PointTag::SCREEN;

/// A column and a row.
pub type Place = (u16, u32);

impl Tracked {
    /// Of all rows of its terminal. `None`: it is gone, or behind a full-screen program.
    pub fn row(&self) -> Option<u32> {
        self.place().ok().flatten().map(|(_, row)| row)
    }
}

impl Screen {
    pub fn follow(&self, row: u32) -> Result<Tracked, Error> {
        self.terminal.track(ALL, 0, row)
    }

    pub fn cols(&self) -> Result<u16, Error> {
        // SAFETY: COLS is a `uint16_t`.
        unsafe { self.terminal.get(ffi::TerminalData::COLS) }
    }

    /// The line of this row goes on in the next one.
    pub fn goes_on(&self, row: u32) -> Result<bool, Error> {
        self.terminal.goes_on(ALL, row)
    }

    /// The edges of the character in this cell: a wide one has two cells.
    pub fn character(&self, (col, row): Place) -> Result<(u16, u16), Error> {
        let width = |col| Ok(self.terminal.width_and_text(ALL, col, row)?.0);
        Ok(match width(col)? {
            ffi::CellWide::WIDE => (col, col + 2),
            ffi::CellWide::SPACER_TAIL if col > 0 => (col - 1, col + 1),
            _ => (col, col + 1),
        })
    }

    /// The first and the last place of the word in this cell, also over the end of a row that was too short for its
    /// line. `None`: nothing was written there.
    pub fn word(&self, (col, row): Place) -> Result<Option<(Place, Place)>, Error> {
        let between: Vec<u32> = BETWEEN_WORDS.chars().map(u32::from).collect();
        let options = ffi::TerminalSelectWordOptions {
            size: size_of::<ffi::TerminalSelectWordOptions>(),
            ref_: self.terminal.cell(ALL, col, row)?,
            boundary_codepoints: between.as_ptr(),
            boundary_codepoints_len: between.len(),
        };
        let mut word = ffi::Selection::default();
        // SAFETY: The terminal, the options with their list, and the pointer to write to are valid, and the
        // reference is of now.
        let code = unsafe {
            let to = &raw mut word;
            ffi::ghostty_terminal_select_word(self.terminal.0, &raw const options, to)
        };
        if code == ffi::Result::NO_VALUE {
            return Ok(None);
        }
        check("ghostty_terminal_select_word", code)?;
        let (from, to) = (self.place_of(&word.start)?, self.place_of(&word.end)?);
        let (_, end) = self.character(to)?;
        Ok(Some((from, (end, to.1))))
    }

    /// The word here is one of the characters between words.
    pub fn is_between_words(&self, (col, row): Place) -> Result<bool, Error> {
        let text = self.text((col, row), (col + 1, row), true)?;
        Ok(text.chars().all(|c| BETWEEN_WORDS.contains(c)))
    }

    fn place_of(&self, cell: &ffi::GridRef) -> Result<Place, Error> {
        let mut at = ffi::PointCoordinate::default();
        // SAFETY: The terminal, the reference of now, and the pointer to write to are valid.
        check("ghostty_terminal_point_from_grid_ref", unsafe {
            ffi::ghostty_terminal_point_from_grid_ref(self.terminal.0, cell, ALL, &raw mut at)
        })?;
        Ok((at.x, at.y))
    }

    /// The text between two places, without the blanks at the end of each line. A line that was too long for a row is
    /// one line. `goes_on`: the last one does so after `to`, and then its blanks are a part of it.
    pub fn text(&self, from: Place, to: Place, goes_on: bool) -> Result<String, Error> {
        let cols = self.cols()?;
        let mut text = String::new();
        let mut start = from;
        for row in from.1..=to.1 {
            let is_last = row == to.1;
            if !is_last && self.goes_on(row)? {
                continue;
            }
            let end = if is_last { to } else { (cols, row) };
            text += &self.line(start, end, is_last && goes_on)?;
            if !is_last {
                text.push('\n');
            }
            start = (0, row + 1);
        }
        Ok(text)
    }

    /// Of one line, which can have several rows.
    fn line(&self, mut from: Place, mut to: Place, goes_on: bool) -> Result<String, Error> {
        let cols = self.cols()?;
        // The library wants the first and the last cell.
        if from.0 >= cols {
            from = (0, from.1 + 1);
        }
        if to.0 == 0 && to.1 > 0 {
            to = (cols, to.1 - 1);
        }
        if (from.1, from.0) >= (to.1, to.0) {
            return Ok(String::new());
        }
        let mut last = to.0 - 1;
        // With the gap before a wide character, the library would take that one too.
        let (width, _) = self.terminal.width_and_text(ALL, last, to.1)?;
        if width == ffi::CellWide::SPACER_HEAD {
            if last == 0 || (last, to.1) == from {
                return Ok(String::new());
            }
            last -= 1;
        }
        let cells = ffi::Selection {
            start: self.terminal.cell(ALL, from.0, from.1)?,
            end: self.terminal.cell(ALL, last, to.1)?,
            rectangle: false,
        };
        let format = Format {
            trim: !goes_on,
            ..Format::plain(Wrapped::Joined)
        };
        let text = self.terminal.format(Some(&cells), &format)?;
        Ok(harmless(&String::from_utf8_lossy(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(cols: u16, output: &str) -> Screen {
        let mut screen = Screen::new(cols, 5).unwrap();
        // Characters join into cells, as in the window.
        screen.write(b"\x1b[?2027h");
        screen.write(output.as_bytes());
        screen
    }

    fn all(screen: &Screen, rows: u32) -> String {
        let to = (screen.cols().unwrap(), rows - 1);
        screen.text((0, 0), to, false).unwrap()
    }

    #[test]
    fn a_wrapped_line_is_one_and_blanks_at_its_end_are_gone() {
        // The blank at the end of the first row is in the middle of the line.
        let text = screen(6, "hello wide world   \r\n\r\n  next  \r\n");
        assert_eq!(all(&text, 7), "hello wide world\n\n  next");
        // A line that fills its row, and does not go on.
        assert_eq!(all(&screen(6, "abcdef\r\nghi"), 2), "abcdef\nghi");
        // What a program erased is not a part of the next line.
        let erased = screen(6, "abcdefghi\x1b[1;4H\x1b[K");
        assert_eq!(all(&erased, 2), "abc\nghi");
    }

    #[test]
    fn wide_and_joined_characters_are_whole() {
        // A wide one that has no place in the last column begins the next row.
        let text = screen(6, "ab漢c 字e\u{301}👩‍👩‍👧");
        assert_eq!(all(&text, 2), "ab漢c 字e\u{301}👩‍👩‍👧");
        assert_eq!(text.character((2, 0)).unwrap(), (2, 4));
        assert_eq!(text.character((3, 0)).unwrap(), (2, 4));
        assert_eq!(text.text((2, 0), (4, 0), false).unwrap(), "漢");
        assert_eq!(text.text((1, 0), (2, 0), false).unwrap(), "b");
    }

    #[test]
    fn a_place_can_be_after_the_last_cell_or_before_the_first() {
        let text = screen(6, "abcdefghi\r\nxyz");
        assert_eq!(text.text((6, 0), (2, 1), false).unwrap(), "gh");
        assert_eq!(text.text((4, 0), (0, 1), false).unwrap(), "ef");
        assert_eq!(text.text((6, 1), (0, 2), false).unwrap(), "\n");
        assert_eq!(text.text((2, 0), (2, 0), false).unwrap(), "");
    }

    #[test]
    fn a_word_is_a_path_or_what_is_between_two() {
        let text = screen(20, "see (src/main.rs:20) now, or a-longer_name.txt");
        let word = |at| {
            let (from, to) = text.word(at).unwrap()?;
            Some(text.text(from, to, true).unwrap())
        };
        assert_eq!(word((7, 0)).as_deref(), Some("src/main.rs"));
        assert_eq!(word((18, 0)).as_deref(), Some("20"));
        // Over the end of a row.
        assert_eq!(word((12, 1)).as_deref(), Some("a-longer_name.txt"));
        assert_eq!(word((2, 2)).as_deref(), Some("a-longer_name.txt"));
        assert_eq!(word((10, 4)), None);
        assert!(text.is_between_words((4, 0)).unwrap());
        assert!(!text.is_between_words((5, 0)).unwrap());
    }
}
