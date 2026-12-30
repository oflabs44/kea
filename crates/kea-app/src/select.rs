//! What somebody selected in a terminal, over the screen and the earlier rows that came from the server.
//!
//! It is on the text and not on the glass: it goes along when the text scrolls. The words and lines are those of
//! the engine (`kea-term`), and here they also go on from one terminal of rows to the next.

use kea_term::{Error, Screen, Tracked};

use crate::earlier::Earlier;
use crate::links::Letter;

/// So many rows above and below the mouse can belong to its line. An address is not longer.
const NEAR: i64 = 20;

/// Between two characters. The row counts from the first one that the terminal of the screen has: the earlier
/// ones are negative. The column is the left edge of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub row: i64,
    pub col: u16,
}

/// What a drag takes: by one click, two, or three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Cell,
    Word,
    Line,
}

impl Unit {
    pub fn of(clicks: u32) -> Unit {
        match clicks {
            0 | 1 => Unit::Cell,
            2 => Unit::Word,
            _ => Unit::Line,
        }
    }
}

/// `None` → `Dragging` with a press → `Held` when the button is up, or `None` when nothing is in it. A press with
/// Shift makes `Held` `Dragging` again. When its text is gone, `Dragging` becomes `Gone`, and `Held` `None`.
#[derive(Default)]
pub enum Selection {
    #[default]
    None,
    /// Nothing that a program writes ends it, as long as its rows are there.
    Dragging {
        range: Range,
        /// Where the mouse is, in points from the first cell that shows.
        mouse: (f32, f32),
        /// What it took, from before the program wrote more. `None`: it wrote nothing since then.
        text: Option<String>,
    },
    /// The button is still down, and copies this.
    Gone(String),
    Held {
        range: Range,
        /// What one copies: as it shows, also while a program draws and holds the new picture back.
        text: String,
        /// The part that the program can still change. When it does, that is another text, and this ends.
        live: Option<Live>,
    },
}

/// The units where a drag began and where it is.
pub struct Range {
    unit: Unit,
    first: [Spot; 2],
    last: [Spot; 2],
    /// A full-screen program had the screen.
    is_alternate: bool,
}

pub struct Live {
    from: Spot,
    text: String,
}

/// A [`Place`] that stays on its text while a program writes.
struct Spot {
    row: Row,
    col: u16,
}

enum Row {
    /// Rows above the screen's terminal, from 1. They never change.
    Earlier(i64),
    Screen(Tracked),
}

impl Range {
    pub fn unit(&self) -> Unit {
        self.unit
    }
}

impl Selection {
    pub fn range(&self) -> Option<&Range> {
        match self {
            Selection::None | Selection::Gone(_) => None,
            Selection::Dragging { range, .. } | Selection::Held { range, .. } => Some(range),
        }
    }

    /// Some of it is in the earlier rows.
    pub fn needs_earlier(&self) -> bool {
        self.range().is_some_and(|range| {
            let mut spots = range.first.iter().chain(&range.last);
            spots.any(|spot| matches!(spot.row, Row::Earlier(_)))
        })
    }
}

/// All rows of a pane that are here, as one text.
#[derive(Clone, Copy)]
pub struct Text<'a> {
    pub screen: &'a Screen,
    pub earlier: &'a Earlier,
}

/// A terminal with some of the rows.
struct Block<'a> {
    screen: &'a Screen,
    /// The rows from the first to before the end.
    rows: (i64, i64),
    /// The line of its last row goes on in the next block.
    goes_on: bool,
}

impl Block<'_> {
    fn inside(&self, place: Place) -> (u16, u32) {
        (place.col, (place.row - self.rows.0) as u32)
    }

    fn outside(&self, (col, row): (u16, u32)) -> Place {
        Place {
            row: self.rows.0 + i64::from(row),
            col,
        }
    }
}

impl<'a> Text<'a> {
    /// From the oldest.
    fn blocks(self) -> Result<Vec<Block<'a>>, Error> {
        let mut first = -(self.earlier.rows() as i64);
        let mut blocks = Vec::new();
        for (screen, rows, goes_on) in self.earlier.terminals() {
            let end = first + rows as i64;
            blocks.push(Block {
                screen,
                rows: (first, end),
                goes_on,
            });
            first = end;
        }
        let [.., all] = self.screen.place()?;
        blocks.push(Block {
            screen: self.screen,
            rows: (0, all as i64),
            goes_on: false,
        });
        Ok(blocks)
    }

    fn spot(self, place: Place) -> Result<Spot, Error> {
        let row = match place.row < 0 {
            true => Row::Earlier(-place.row),
            false => Row::Screen(self.screen.follow(place.row as usize)?),
        };
        Ok(Spot {
            row,
            col: place.col,
        })
    }

    fn place(self, spot: &Spot) -> Option<Place> {
        let row = match &spot.row {
            Row::Earlier(up) => (*up <= self.earlier.rows() as i64).then_some(-up)?,
            Row::Screen(row) => row.row().ok()?? as i64,
        };
        Some(Place { row, col: spot.col })
    }

    /// The first and the last place of it. `None`: its text is gone.
    pub fn ends(self, range: &Range) -> Result<Option<(Place, Place)>, Error> {
        if self.screen.is_alternate()? != range.is_alternate {
            return Ok(None);
        }
        let spots = range.first.iter().chain(&range.last);
        let places: Option<Vec<_>> = spots.map(|spot| self.place(spot)).collect();
        Ok(places.and_then(|all| Some((*all.iter().min()?, *all.iter().max()?))))
    }

    /// What a press or a drag takes at this row and this many cells from the left. A row that is not here is the
    /// nearest one.
    fn unit(self, unit: Unit, row: i64, x: f32) -> Result<[Place; 2], Error> {
        let blocks = self.blocks()?;
        let cols = self.screen.cols()?;
        let last = blocks.last().map_or(0, |block| block.rows.1 - 1);
        let row = row.clamp(blocks[0].rows.0, last);
        let on = blocks.iter().position(|block| row < block.rows.1);
        let on = on.unwrap_or(blocks.len() - 1);
        let block = &blocks[on];
        let col = (x.max(0.0) as u16).min(cols - 1);
        let (left, right) = block.screen.character(block.inside(Place { row, col }))?;
        let cell = [left, right.min(cols)].map(|col| Place { row, col });
        Ok(match unit {
            Unit::Cell => {
                // The nearer edge of the character.
                let is_left = x < f32::from(left + right) / 2.0;
                [cell[usize::from(!is_left)]; 2]
            }
            Unit::Word => word(&blocks, on, cell[0])?.unwrap_or(cell),
            Unit::Line => {
                let goes_on = |row: i64| {
                    let block = blocks.iter().find(|block| row < block.rows.1);
                    block.map_or(Ok(false), |block| match row + 1 == block.rows.1 {
                        true => Ok(block.goes_on),
                        false => block.screen.goes_on((row - block.rows.0) as u32),
                    })
                };
                let (mut from, mut to) = (row, row);
                while from > blocks[0].rows.0 && goes_on(from - 1)? {
                    from -= 1;
                }
                while goes_on(to)? {
                    to += 1;
                }
                [Place { row: from, col: 0 }, Place { row: to, col: cols }]
            }
        })
    }

    pub fn range(self, unit: Unit, row: i64, x: f32) -> Result<Range, Error> {
        let ends = self.unit(unit, row, x)?;
        let spots = || Ok([self.spot(ends[0])?, self.spot(ends[1])?]);
        Ok(Range {
            unit,
            first: spots()?,
            last: spots()?,
            is_alternate: self.screen.is_alternate()?,
        })
    }

    /// Goes with the mouse to here. False: it is there.
    pub fn extend(self, range: &mut Range, row: i64, x: f32) -> Result<bool, Error> {
        let to = self.unit(range.unit, row, x)?;
        if [0, 1].map(|n| self.place(&range.last[n])) == to.map(Some) {
            return Ok(false);
        }
        range.last = [self.spot(to[0])?, self.spot(to[1])?];
        Ok(true)
    }

    /// The characters of the line in this row, each with its place. A line can go over many rows, and only those near
    /// this one come.
    pub fn line(self, row: i64) -> Result<Vec<Letter>, Error> {
        let blocks = self.blocks()?;
        let block_of = |row: i64| {
            let mut blocks = blocks.iter();
            blocks.find(|block| (block.rows.0..block.rows.1).contains(&row))
        };
        let goes_on = |row: i64| match block_of(row) {
            Some(block) if row + 1 == block.rows.1 => Ok(block.goes_on),
            Some(block) => block.screen.goes_on(block.inside(Place { row, col: 0 }).1),
            None => Ok(false),
        };
        let (mut first, mut last) = (row, row);
        while row - first < NEAR && goes_on(first - 1)? {
            first -= 1;
        }
        while last - row < NEAR && goes_on(last)? {
            last += 1;
        }
        let mut all = Vec::new();
        for row in first..=last {
            if let Some(block) = block_of(row) {
                let (_, inside) = block.inside(Place { row, col: 0 });
                let letters = block.screen.characters(inside)?.into_iter();
                all.extend(letters.map(|(col, text)| Letter { row, col, text }));
            }
        }
        Ok(all)
    }

    /// See [`Screen::link`].
    pub fn link(self, place: Place) -> Result<Option<String>, Error> {
        let blocks = self.blocks()?;
        let block = blocks.iter().find(|block| place.row < block.rows.1);
        block.map_or(Ok(None), |block| block.screen.link(block.inside(place)))
    }

    /// The text between two places, as one copies it. Without empty lines at the end, so that a paste into a shell
    /// does not run it.
    pub fn read(self, from: Place, to: Place) -> Result<String, Error> {
        let mut text = String::new();
        for block in self.blocks()? {
            let (first, end) = block.rows;
            if from.row >= end || to.row < first {
                continue;
            }
            let start = from.max(Place { row: first, col: 0 });
            let is_last = to.row < end;
            let stop = match is_last {
                true => to,
                false => Place {
                    row: end - 1,
                    col: block.screen.cols()?,
                },
            };
            let goes_on = !is_last && block.goes_on;
            let (start, stop) = (block.inside(start), block.inside(stop));
            text += &block.screen.text(start, stop, goes_on)?;
            if !is_last && !goes_on {
                text.push('\n');
            }
        }
        text.truncate(text.trim_end_matches('\n').len());
        Ok(text)
    }

    /// The part of it on the screen itself, where the program writes. The rows before that never change.
    pub fn live(self, range: &Range) -> Result<Option<Live>, Error> {
        let [_, shown, all] = self.screen.place()?;
        let row = (all - shown) as i64;
        let Some((from, to)) = self.ends(range)? else {
            return Ok(None);
        };
        let from = from.max(Place { row, col: 0 });
        if from >= to {
            return Ok(None);
        }
        Ok(Some(Live {
            from: self.spot(from)?,
            text: self.read(from, to)?,
        }))
    }

    /// It is still what somebody selected.
    pub fn is_same(self, live: &Live, to: Place) -> Result<bool, Error> {
        match self.place(&live.from) {
            Some(from) => Ok(self.read(from, to)? == live.text),
            None => Ok(false),
        }
    }
}

/// The word in the cell at this place, over the seams between the blocks. `None`: nothing was written there.
fn word(blocks: &[Block], on: usize, at: Place) -> Result<Option<[Place; 2]>, Error> {
    let block = &blocks[on];
    let of = |block: &Block, at: Place| {
        let word = block.screen.word(block.inside(at))?;
        Ok(word.map(|(from, to)| (block.outside(from), block.outside(to))))
    };
    let kind = |block: &Block, at: Place| block.screen.is_between_words(block.inside(at));
    let Some((mut from, mut to)) = of(block, at)? else {
        return Ok(None);
    };
    let is_between = kind(block, at)?;
    for pair in blocks[..=on].windows(2).rev() {
        let (before, block) = (&pair[0], &pair[1]);
        if from.row != block.rows.0 || from.col != 0 || !before.goes_on {
            break;
        }
        let row = before.rows.1 - 1;
        let (_, y) = before.inside(Place { row, col: 0 });
        let (col, _) = before.screen.character((before.screen.last(y)?, y))?;
        let end = Place { row, col };
        match of(before, end)? {
            Some((start, _)) if kind(before, end)? == is_between => from = start,
            _ => break,
        }
    }
    for pair in blocks[on..].windows(2) {
        let (block, after) = (&pair[0], &pair[1]);
        let row = block.rows.1 - 1;
        let (_, y) = block.inside(Place { row, col: 0 });
        let (_, col) = block.screen.character((block.screen.last(y)?, y))?;
        let end = Place { row, col };
        let begin = Place {
            row: after.rows.0,
            col: 0,
        };
        if to != end || !block.goes_on {
            break;
        }
        match of(after, begin)? {
            Some((_, stop)) if kind(after, begin)? == is_between => to = stop,
            _ => break,
        }
    }
    Ok(Some([from, to]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::earlier::{More, Part};
    use crate::theme::Theme;

    /// The screen of the window, and the rows before it from the server's own terminal, in parts of `rows`.
    fn window(output: &str, rows: usize) -> (Screen, Earlier) {
        let mut server = Screen::new(10, 4).unwrap();
        server.write(output.as_bytes());
        let (mut screen, mut picture) = (Screen::new(10, 4).unwrap(), Vec::new());
        let has = kea_term::Has::ScreenOnly;
        assert!(
            server
                .picture(has, kea_term::Images::Names, usize::MAX, &mut picture)
                .unwrap()
        );
        screen.write(&picture);
        let mut mark = server.mark().unwrap();
        let mut earlier = Earlier::new(More::Open);
        loop {
            let part = server.earlier(&mark, rows, usize::MAX);
            let part = part.unwrap().unwrap();
            mark = part.before;
            let came = kea_client::Earlier {
                cols: part.cols.try_into().unwrap(),
                rows: part.rows as u64,
                output: String::from_utf8(part.output).unwrap(),
                more: part.more as u64,
                goes_on: part.goes_on,
            };
            let colors = Theme::default().terminal();
            match Part::new(&came, &colors, (0, 0)).unwrap() {
                Some(part) => earlier.add(part, &screen).unwrap(),
                None => return (screen, earlier),
            }
        }
    }

    #[test]
    fn lines_and_words_are_whole_where_the_parts_meet() {
        // Rows of 10: a word over five of them, a blank at the end of a row, a line that fills its row, and a wide
        // character that has no place in the last column.
        let lines = [
            "first",
            "a/long/path/over/more/than/three/rows.txt",
            "123456789 bcd",
            "0123456789",
            "",
            "123456789漢字 x",
            "last one of all, over the screen",
        ];
        let output = lines.join("\r\n");
        for rows in 1..8 {
            let (screen, earlier) = window(&output, rows);
            let text = Text {
                screen: &screen,
                earlier: &earlier,
            };
            let first = -(earlier.rows() as i64);
            let all = text.read(Place { row: first, col: 0 }, Place { row: 3, col: 10 });
            assert_eq!(all.unwrap(), lines.join("\n"), "parts of {rows}");
            let takes = |unit, row| {
                let range = text.range(unit, first + row, 0.0).unwrap();
                let (from, to) = text.ends(&range).unwrap().unwrap();
                text.read(from, to).unwrap()
            };
            for row in 1..=5 {
                assert_eq!(
                    takes(Unit::Word, row),
                    lines[1],
                    "row {row}, parts of {rows}"
                );
                assert_eq!(
                    takes(Unit::Line, row),
                    lines[1],
                    "row {row}, parts of {rows}"
                );
            }
            assert_eq!(takes(Unit::Line, 7), lines[2]);
            assert_eq!(takes(Unit::Line, 8), lines[3]);
        }
    }

    /// Lines as programs write them, in a window that has other widths than the server had, and in parts.
    #[test]
    fn what_is_copied_is_what_the_program_wrote() {
        let mut seed = 7_u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % below
        };
        let colors = Theme::default().terminal();
        let letters = ["x", "漢", "a b", "word ", "e\u{301}", "👩‍👩‍👧", " ", "é", "/"];
        for run in 0..60 {
            let mut server = Screen::new(20, 6).unwrap();
            server.write(b"\x1b[?2027h");
            let mut lines = Vec::new();
            for _ in 0..40 {
                let mut line = String::new();
                for _ in 0..[0, 1, 5, 12, 19, 20, 21, 45][random(8)] {
                    line += letters[random(letters.len())];
                }
                lines.push(line.trim_end().to_owned());
            }
            lines.push("end".to_owned());
            server.write(lines.join("\r\n").as_bytes());
            let mut mark = server.mark().unwrap();
            let (mut window, mut picture) = (Screen::new(20, 6).unwrap(), Vec::new());
            let has = kea_term::Has::ScreenOnly;
            assert!(
                server
                    .picture(has, kea_term::Images::Names, usize::MAX, &mut picture)
                    .unwrap()
            );
            window.write(&picture);
            let mut earlier = Earlier::new(More::Open);
            let rows = 1 + random(30);
            loop {
                let part = server.earlier(&mark, rows, usize::MAX).unwrap().unwrap();
                mark = part.before;
                let came = kea_client::Earlier {
                    cols: part.cols.try_into().unwrap(),
                    rows: part.rows as u64,
                    output: String::from_utf8(part.output).unwrap(),
                    more: part.more as u64,
                    goes_on: part.goes_on,
                };
                // The answer is on its way when both get a new width.
                if random(3) == 0 {
                    let cols = [20, 13, 31, 7][random(4)];
                    server.resize(cols, 6, (0, 0)).unwrap();
                    window.resize(cols, 6, (0, 0)).unwrap();
                    earlier.resize((cols, 6)).unwrap();
                }
                if let Some(part) = Part::new(&came, &colors, (0, 0)).unwrap() {
                    earlier.add(part, &window).unwrap();
                }
                if came.more == 0 {
                    break;
                }
            }
            let text = Text {
                screen: &window,
                earlier: &earlier,
            };
            let first = -(earlier.rows() as i64);
            let [.., all] = window.place().unwrap();
            let cols = window.cols().unwrap();
            let last = all as i64 - 1;
            let got = text.read(
                Place { row: first, col: 0 },
                Place {
                    row: last,
                    col: cols,
                },
            );
            let got = got.unwrap();
            for (n, (got, want)) in got.split('\n').zip(&lines).enumerate() {
                assert_eq!(got, want, "line {n} of run {run}, parts of {rows}");
            }
            assert_eq!(got, lines.join("\n"), "run {run}, parts of {rows}");
            // A triple click in each row takes one of the lines, and all of them come.
            let (mut row, mut taken) = (first, Vec::new());
            while row <= last {
                let range = text.range(Unit::Line, row, 0.0).unwrap();
                let (from, to) = text.ends(&range).unwrap().unwrap();
                assert_eq!(from.row, row, "run {run}");
                let line = text.read(from, to).unwrap();
                // And a double click takes one of its words.
                for _ in 0..3 {
                    let at = Place {
                        row: from.row + random((to.row - from.row + 1) as usize) as i64,
                        col: random(cols.into()) as u16,
                    };
                    let cell = text.range(Unit::Word, at.row, f32::from(at.col)).unwrap();
                    let (begin, end) = text.ends(&cell).unwrap().unwrap();
                    let word = text.read(begin, end).unwrap();
                    let blocks = text.blocks().unwrap();
                    let block = blocks.iter().find(|block| at.row < block.rows.1).unwrap();
                    let (_, right) = block.screen.character(block.inside(at)).unwrap();
                    let next = Place {
                        row: at.row,
                        col: right.min(cols),
                    };
                    // The gap before a wide character, or a blank.
                    let y = block.inside(at);
                    if block
                        .screen
                        .text(y, (next.col, y.1), true)
                        .unwrap()
                        .trim()
                        .is_empty()
                    {
                        continue;
                    }
                    let before = text.read(from, next).unwrap();
                    if word.trim().is_empty() {
                        continue;
                    }
                    let start = before.rfind(' ').map_or(0, |at| at + 1);
                    let stop = line[before.len()..].find(' ');
                    let stop = stop.map_or(line.len(), |at| before.len() + at);
                    assert_eq!(
                        word,
                        line[start..stop],
                        "run {run}, parts of {rows}, {at:?} of {line:?}"
                    );
                }
                taken.push(line);
                row = to.row + 1;
            }
            assert_eq!(taken.join("\n").trim_end(), lines.join("\n"), "run {run}");
        }
    }
}
