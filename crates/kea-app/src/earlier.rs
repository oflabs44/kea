//! The rows of a terminal from before the window opened its pane.
//!
//! The first picture has only the screen, so that a slow link carries little. When a person scrolls back, the server
//! gives the older rows in parts, from the newest. They stay beside the screen and not in it: nothing can be put before
//! the rows that a terminal has. They go when the terminal has a new size, and the server is asked again.

use kea_term::{Cell, Colors, Error, Screen, Tracked, View};
use tokio::time::Instant;

use crate::glide::LATE;

/// The next part is asked for when fewer rows than this are above those that show. It is as much as one part: at
/// 160 ms for an answer, that is enough for 3000 rows in a second, and a hard flick makes about 600.
const AHEAD: u64 = kea_client::EARLIER_ROWS;

/// What the server has beyond the parts that are here.
///
/// `Open` → `Asked` → `Open` or `Over`. A new picture or a new size makes each of them `Open` again, and a picture
/// with a full-screen program makes it `Covered`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum More {
    /// There can be older rows.
    Open,
    Asked(Instant),
    /// A full-screen program covered them in the picture, so the server cannot say where they end. It needs a new
    /// picture when that program is gone.
    Covered,
    /// There are none, or the server does not give them.
    Over,
}

pub struct Earlier {
    pub more: More,
    /// How many rows the server has above the parts, as its last answer says. 0 before the first one.
    pub older: u64,
    /// The newest first.
    parts: Vec<Part>,
    /// So many of their rows are between the first one that shows and the screen.
    pub up: usize,
    /// The row of the screen right below them. The screen keeps only so many rows.
    below: Option<Tracked>,
}

/// Rows that came together. They are in a terminal of their own, which needs far less memory than cells.
pub struct Part {
    screen: Screen,
    view: View,
    height: usize,
    rows: usize,
    /// The line of its last row goes on in the row below it.
    goes_on: bool,
}

impl Part {
    /// `cols` and `height`: of the pane. `None`: they are of another width, or there are none.
    pub fn new(
        came: &kea_client::Earlier,
        (cols, height): (u16, u16),
        colors: &Colors,
    ) -> Result<Option<Part>, Error> {
        let rows = usize::try_from(came.rows).unwrap_or(0);
        if came.cols.get() != cols || rows == 0 {
            return Ok(None);
        }
        let height = height.min(u16::try_from(rows).unwrap_or(u16::MAX));
        let mut screen = Screen::new(cols, height)?;
        screen.set_colors(colors)?;
        screen.write(came.output.as_bytes());
        Ok(Some(Part {
            screen,
            view: View::new()?,
            height: height.into(),
            rows,
            goes_on: came.goes_on,
        }))
    }

    /// Gives `count` rows from this one on.
    fn read(
        &mut self,
        mut from: usize,
        count: usize,
        mut row: impl FnMut(&[Cell]),
    ) -> Result<(), Error> {
        let end = from + count;
        while from < end {
            let top = from.min(self.rows - self.height);
            let [now, ..] = self.screen.place()?;
            self.screen.scroll(top as isize - now as isize)?;
            self.view.update(&mut self.screen)?;
            self.view.all(|y, cells| {
                if (from..end).contains(&(top + usize::from(y))) {
                    row(cells);
                }
            })?;
            from = top + self.height;
        }
        Ok(())
    }
}

impl Earlier {
    pub fn new(more: More) -> Earlier {
        Earlier {
            more,
            older: 0,
            parts: Vec::new(),
            up: 0,
            below: None,
        }
    }

    pub fn rows(&self) -> usize {
        self.parts.iter().map(|part| part.rows).sum()
    }

    /// The terminals with the rows, from the oldest: each with how many it has, and whether its last line goes on.
    pub fn terminals(&self) -> impl Iterator<Item = (&Screen, usize, bool)> {
        let parts = self.parts.iter().rev();
        parts.map(|part| (&part.screen, part.rows, part.goes_on))
    }

    /// The rows above those that show, when the screen has `above` itself. The first part also says how many rows
    /// there are, for the scroll bar, so it does not wait until few are left.
    pub fn wants(&self, above: u64) -> bool {
        let is_near = above + ((self.rows() - self.up) as u64) < AHEAD;
        self.more == More::Open && (self.parts.is_empty() || is_near)
    }

    /// Rows are on their way, and not for too long.
    pub fn waits(&self) -> bool {
        matches!(self.more, More::Asked(since) if since.elapsed().as_secs_f64() < LATE)
    }

    /// Nobody knows yet how many rows there are, and the server will say it soon.
    pub fn is_counting(&self) -> bool {
        self.parts.is_empty() && self.waits()
    }

    /// `screen`: the one below them.
    pub fn add(&mut self, part: Part, screen: &Screen) -> Result<(), Error> {
        if self.below.is_none() {
            self.below = Some(screen.oldest()?);
        }
        self.parts.push(part);
        Ok(())
    }

    /// The screen dropped rows, so some are missing between these and it.
    pub fn is_cut(&self) -> bool {
        self.below.as_ref().is_some_and(Tracked::is_gone)
    }

    /// Gives the first `count` rows that show.
    pub fn read(&mut self, count: usize, mut row: impl FnMut(usize, &[Cell])) -> Result<(), Error> {
        let (mut y, mut below) = (0, self.rows());
        // From the oldest part.
        for part in self.parts.iter_mut().rev() {
            below -= part.rows;
            // How far the next row is from the screen. 1 is right above it.
            let far = self.up - y;
            if y < count && far > below {
                let from = part.rows - (far - below);
                part.read(from, (part.rows - from).min(count - y), |cells| {
                    row(y, cells);
                    y += 1;
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    /// What the engine of the server gives is what shows.
    #[test]
    fn a_part_shows_the_rows_of_the_server() {
        let mut server = Screen::new(80, 24).unwrap();
        let lines: String = (1..=600).map(|n| format!("line {n}\r\n")).collect();
        server.write(lines.as_bytes());
        let mark = server.mark().unwrap();
        // The window gives the pane its size after the first picture.
        server.resize(100, 37, (10, 20)).unwrap();
        let part = server.earlier(&mark, 0, 500, usize::MAX).unwrap().unwrap();
        let came = kea_client::Earlier {
            cols: part.cols.try_into().unwrap(),
            rows: part.rows as u64,
            output: String::from_utf8(part.output).unwrap(),
            more: part.more as u64,
            goes_on: part.goes_on,
        };
        let part = Part::new(&came, (100, 37), &Theme::default().terminal());
        let mut earlier = Earlier::new(More::Open);
        let screen = Screen::new(100, 37).unwrap();
        earlier.add(part.unwrap().unwrap(), &screen).unwrap();
        for up in [1, 36, 37, 50, 500] {
            earlier.up = up;
            let mut rows = Vec::new();
            let read = |_, cells: &[Cell]| {
                let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
                rows.push((text.trim().to_owned(), cells[0].color));
            };
            earlier.read(up.min(37), read).unwrap();
            let color = Theme::default().terminal().text;
            let want: Vec<_> = (578 - up..578)
                .take(37)
                .map(|n| (format!("line {n}"), color))
                .collect();
            assert_eq!(rows, want);
        }
    }
}
