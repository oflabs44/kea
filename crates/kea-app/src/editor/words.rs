//! What is wrong in a line, in words behind its code. Neovim has them as virtual text in cells. Kea draws them in its
//! own font, on what the cells leave free.

use std::collections::HashMap;
use std::ops::Range;

use kea_client::theme::{self, CONTRAST, mix};
use kea_nvim::screen::Cell;
use kea_term::Rgb;
use rune::{El, TextStyle, el, row, text};

use super::gutter::Part;
use super::look::{Look, Mark};
use crate::draw::rgb;
use crate::theme::Theme;

/// With fewer cells than this, words that are cut say nothing.
const LEAST: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    /// The first cell that is theirs, and that Kea leaves empty.
    pub col: usize,
    /// Empty: there is no room for them.
    says: String,
    /// How many more are wrong in this line.
    more: usize,
    color: Rgb,
}

impl Words {
    /// `None` also for those that somebody put in the middle of the code. They stay as Neovim has them. `behind`: the
    /// ground of the row, when it has one of its own.
    pub fn read(
        cells: &[Cell],
        looks: &HashMap<u64, Look>,
        behind: Option<Rgb>,
        theme: &Theme,
    ) -> Option<Words> {
        let mark = |cell: &Cell| match looks[&cell.highlight].part {
            Some(Part::Words(mark)) => Some(mark),
            _ => None,
        };
        let col = cells.iter().position(|cell| mark(cell).is_some())?;
        // One for each language server, with room between them.
        let mut runs: Vec<(Mark, Range<usize>)> = Vec::new();
        for (at, cell) in cells.iter().enumerate().skip(col) {
            match (mark(cell), runs.last_mut()) {
                // The signs before the words can be of lesser faults.
                (Some(mark), Some((last, run))) if run.end == at => {
                    (*last, run.end) = (mark, at + 1);
                }
                (Some(mark), _) => runs.push((mark, at..at + 1)),
                (None, _) if cell.text.trim().is_empty() => {}
                (None, _) => return None,
            }
        }
        let read = |run: &Range<usize>| {
            let says: String = cells[run.clone()].iter().map(|c| c.text.as_str()).collect();
            let says = says.trim_matches([' ', '■']);
            // `setup.lua` says first how many more there are, because the end can be cut.
            let more = says.strip_prefix('+').and_then(|says| says.split_once(' '));
            let more = more.and_then(|(more, says)| Some((more.parse().ok()?, says)));
            let (more, says) = more.unwrap_or((0, says));
            (says.trim_start().to_owned(), more)
        };
        let (mark, run) = runs.iter().min_by_key(|(mark, _)| *mark as u8)?;
        let (mut says, _) = read(run);
        let more = runs.iter().map(|(_, run)| read(run).1 + 1).sum::<usize>() - 1;
        if run.end == cells.len() {
            match run.len() < LEAST {
                true => says.clear(),
                false => says.push('…'),
            }
        }
        // Not as strong as the sign beside the line, and the same in every row without a ground of its own.
        let full = mark.color(theme);
        let on = [
            behind.unwrap_or(theme.surface),
            theme.selected,
            theme.surface,
        ];
        let color = theme::readable(mix(full, theme.surface, 0.8), full, &on, CONTRAST);
        Some(Words {
            col,
            says,
            more,
            color: color.unwrap_or(full),
        })
    }

    /// `x`, `y`: of the row. `cols`: how many cells it has.
    pub fn view(
        &self,
        (x, y): (f32, f32),
        cols: u16,
        (w, h): (f32, f32),
        theme: &Theme,
    ) -> Option<El> {
        if self.says.is_empty() {
            return None;
        }
        let font = TextStyle {
            size: theme.font.size.min(h * 0.6),
            ..theme.font
        };
        let left = (self.col + 1) as f32 * w;
        let says = text(self.says.clone()).font(font).color(rgb(self.color));
        let more = (self.more > 0).then(|| {
            let more = text(format!("+{}", self.more)).font(font);
            more.color(rgb(theme.quiet))
        });
        let line = row().items_center().gap(w).pb(1.0);
        let line = line.size(f32::from(cols) * w - left, h);
        let line = line.child(says.shrink().truncate()).children(more);
        Some(el().absolute(x + left, y).child(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words of a row: `!` begins an error, `?` a warning, and `.` ends it. Those are no cells.
    fn read(cells: &str) -> Option<Words> {
        let part = |mark| {
            let mut look = Look::default();
            look.part = Some(Part::Words(mark));
            look
        };
        let looks = [
            (0, Look::default()),
            (1, part(Mark::Error)),
            (2, part(Mark::Warning)),
        ];
        let mut highlight = 0;
        let cells = cells.chars().filter_map(|c| {
            highlight = match c {
                '.' => 0,
                '!' => 1,
                '?' => 2,
                _ => {
                    return Some(Cell {
                        text: c.into(),
                        highlight,
                    });
                }
            };
            None
        });
        let cells: Vec<_> = cells.collect();
        Words::read(&cells, &looks.into(), None, &Theme::default())
    }

    #[test]
    fn a_line_has_the_words_of_its_worst_fault_and_only_where_there_is_room() {
        let says = |cells| read(cells).map(|words| (words.col, words.says, words.more));
        let is = |col, says: &str, more| Some((col, says.to_owned(), more));
        assert_eq!(says("let x  ! no x.   "), is(7, "no x", 0));
        assert_eq!(says("a ?! +2 no x.  ? unused.  "), is(2, "no x", 3));
        // As Neovim writes it without the setup of Kea.
        assert_eq!(says("a ?■■ unused.  "), is(2, "unused", 0));
        assert_eq!(says("a ! this is too long"), is(2, "this is too long…", 0));
        assert_eq!(says("let x = 1; ! this is"), is(11, "", 0));
        // Somebody put them into the code.
        assert_eq!(says("let! no x. = 1  "), None);
    }
}
