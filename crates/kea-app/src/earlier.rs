//! The rows of a terminal from before the window opened its pane.
//!
//! The first picture has only the screen, so that a slow link carries little. When a person scrolls back, the server
//! gives the older rows in parts, from the newest. They stay beside the screen and not in it: nothing can be put before
//! the rows that a terminal has. At a new width they wrap again, as those of the screen do.

use kea_term::{Cell, Colors, Error, Piece, Screen, Tracked, View};
use tokio::time::Instant;

use crate::glide::LATE;
use crate::image;

/// The next part is asked for when fewer rows than this are above those that show. It is as much as one part: at
/// 160 ms for an answer, that is enough for 3000 rows in a second, and a hard flick makes about 600.
const AHEAD: u64 = kea_client::EARLIER_ROWS;

/// What the server has beyond the parts that are here.
///
/// `Open` → `Asked` → `Open` or `Over`. A new picture makes each of them `Open` again, and a picture with a full-screen
/// program makes it `Covered`.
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
    /// How many rows the server has above the parts, as its last answer says. `None`: it did not say it yet for this
    /// width.
    pub older: Option<u64>,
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
    /// `None`: there are no rows.
    ///
    /// `cell`: its size in pixels, for the images.
    pub fn new(
        came: &kea_client::Earlier,
        colors: &Colors,
        cell: (u16, u16),
    ) -> Result<Option<Part>, Error> {
        let Some(rows) = u16::try_from(came.rows).ok().filter(|rows| *rows > 0) else {
            return Ok(None);
        };
        let mut screen = Screen::new(came.cols.get(), rows)?;
        screen.resize(came.cols.get(), rows, cell)?;
        screen.set_colors(colors)?;
        screen.take_names();
        screen.write(came.output.as_bytes());
        // After a full last row, the cursor waits behind it, and would get an empty row of its own at a new width.
        screen.write(b"\r");
        image::look(&screen)?;
        Ok(Some(Part {
            screen,
            view: View::new()?,
            height: rows.into(),
            rows: rows.into(),
            goes_on: came.goes_on,
        }))
    }

    /// Wraps the rows for a pane of this size. Gives where the text of the row `at` is then.
    fn resize(&mut self, (cols, height): (u16, u16), at: usize) -> Result<usize, Error> {
        let text = self.screen.follow(at)?;
        // With one row, that of the cursor, it has no empty ones below the last one.
        let cell = self.screen.cell();
        self.screen.resize(cols, 1, cell)?;
        let [.., rows] = self.screen.place()?;
        self.rows = usize::try_from(rows).unwrap_or(usize::MAX);
        self.height = self.rows.min(height.into());
        self.screen.resize(cols, self.height as u16, cell)?;
        Ok(text.row()?.unwrap_or(0))
    }

    /// Gives `count` rows from this one on.
    fn read(
        &mut self,
        mut from: usize,
        count: usize,
        mut row: impl FnMut(&[Cell], &[Piece]),
    ) -> Result<(), Error> {
        let end = from + count;
        while from < end {
            let top = from.min(self.rows - self.height);
            let [now, ..] = self.screen.place()?;
            self.screen.scroll(top as isize - now as isize)?;
            self.view.update(&mut self.screen)?;
            let pieces = self.view.pieces().to_vec();
            self.view.all(|y, cells| {
                if (from..end).contains(&(top + usize::from(y))) {
                    let pieces = pieces.iter().filter(|(row, _)| *row == y);
                    row(cells, &pieces.map(|(_, piece)| *piece).collect::<Vec<_>>());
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
            older: None,
            parts: Vec::new(),
            up: 0,
            below: None,
        }
    }

    pub fn recolour(&mut self, colors: &Colors) -> Result<(), Error> {
        let mut parts = self.parts.iter_mut();
        parts.try_for_each(|part| part.screen.set_colors(colors))
    }

    /// How many parts came.
    pub fn count(&self) -> usize {
        self.parts.len()
    }

    pub fn rows(&self) -> usize {
        self.parts.iter().map(|part| part.rows).sum()
    }

    /// The terminals with the rows, from the oldest: each with how many it has, and whether its last line goes on.
    pub fn terminals(&self) -> impl Iterator<Item = (&Screen, usize, bool)> {
        let parts = self.parts.iter().rev();
        parts.map(|part| (&part.screen, part.rows, part.goes_on))
    }

    /// The rows above those that show, when the screen has `above` itself. An answer also says how many rows there
    /// are, for the scroll bar, so the first one at a width does not wait until few are left.
    pub fn wants(&self, above: u64) -> bool {
        let is_near = above + ((self.rows() - self.up) as u64) < AHEAD;
        self.more == More::Open && (self.older.is_none() || is_near)
    }

    /// Rows are on their way, and not for too long.
    pub fn waits(&self) -> bool {
        matches!(self.more, More::Asked(since) if since.elapsed().as_secs_f64() < LATE)
    }

    /// Nobody knows yet how many rows there are, and the server will say it soon.
    pub fn is_counting(&self) -> bool {
        self.older.is_none() && self.waits()
    }

    /// `screen`: the one below them. It can have another width than the terminal of the server had.
    pub fn add(&mut self, mut part: Part, screen: &Screen) -> Result<(), Error> {
        part.resize(screen.size()?, 0)?;
        if self.below.is_none() {
            self.below = Some(screen.follow(0)?);
        }
        self.parts.push(part);
        Ok(())
    }

    /// Wraps the rows for a pane of this size. The first one that shows is then the one with the same text.
    pub fn resize(&mut self, size: (u16, u16)) -> Result<(), Error> {
        let (mut below, mut now_below, mut up) = (0, 0, 0);
        for part in &mut self.parts {
            // How far that row is from the end of this part. It is in this one, or 0 or too much.
            let far = self.up.saturating_sub(below);
            let is_here = (1..=part.rows).contains(&far);
            below += part.rows;
            let at = part.resize(size, if is_here { part.rows - far } else { 0 })?;
            now_below += part.rows;
            if is_here {
                up = now_below - at;
            }
        }
        self.up = up;
        self.older = self.older.filter(|older| *older == 0);
        Ok(())
    }

    /// The screen dropped rows, so some are missing between these and it.
    pub fn is_cut(&self) -> bool {
        self.below.as_ref().is_some_and(Tracked::is_gone)
    }

    /// Gives the first `count` rows that show.
    pub fn read(
        &mut self,
        count: usize,
        mut row: impl FnMut(usize, &[Cell], &[Piece]),
    ) -> Result<(), Error> {
        let (mut y, mut below) = (0, self.rows());
        // From the oldest part.
        for part in self.parts.iter_mut().rev() {
            below -= part.rows;
            // How far the next row is from the screen. 1 is right above it.
            let far = self.up - y;
            if y < count && far > below {
                let from = part.rows - (far - below);
                part.read(from, (part.rows - from).min(count - y), |cells, pieces| {
                    row(y, cells, pieces);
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
        let (came, _) = next(&server, &mark, 500);
        let part = Part::new(&came, &Theme::default().terminal(), (0, 0));
        let mut earlier = Earlier::new(More::Open);
        let screen = Screen::new(100, 37).unwrap();
        earlier.add(part.unwrap().unwrap(), &screen).unwrap();
        for up in [1, 36, 37, 50, 500] {
            earlier.up = up;
            let mut rows = Vec::new();
            let read = |_, cells: &[Cell], _: &[Piece]| {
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

    /// The next rows of the server before the mark, as the window gets them, and where those before them end.
    fn next(
        server: &Screen,
        mark: &kea_term::Mark,
        rows: usize,
    ) -> (kea_client::Earlier, kea_term::Mark) {
        let part = server.earlier(mark, rows, usize::MAX).unwrap().unwrap();
        let came = kea_client::Earlier {
            cols: part.cols.try_into().unwrap(),
            rows: part.rows as u64,
            output: String::from_utf8(part.output).unwrap(),
            more: part.more as u64,
            goes_on: part.goes_on,
        };
        (came, part.before)
    }

    #[test]
    fn no_text_is_lost_or_there_twice_when_the_width_changes_between_two_parts() {
        let mut seed = 1_u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % below
        };
        let colors = Theme::default().terminal();
        for run in 0..60 {
            let (mut server, mut wrote) = (Screen::new(40, 10).unwrap(), String::new());
            for n in 0..150 {
                // The longest one has more rows than a part.
                let len = [0, 3, 39, 40, 41, 80, 150, 3000][random(if n == 75 { 8 } else { 7 })];
                let letter = ["x", "日", "a ", "\x1b[41mr\x1b[0m"][random(4)];
                server.write(format!("{n}:{}\r\n", letter.repeat(len)).as_bytes());
                let seen = if letter.len() > 4 { "r" } else { letter.trim() };
                wrote += &format!("{n}:{}", seen.repeat(len));
            }
            let mut mark = server.mark().unwrap();
            let screen = server.shown(0, kea_term::Wrapped::Rows).unwrap().screen;
            let mut window = Screen::new(40, 10).unwrap();
            let mut earlier = Earlier::new(More::Open);
            for size in [(40, 10), (23, 10), (61, 30), (40, 4)].into_iter().cycle() {
                // The answer is on its way when the window gets its new size.
                let (came, before) = next(&server, &mark, 60);
                mark = before;
                server.resize(size.0, size.1, (0, 0)).unwrap();
                window.resize(size.0, size.1, (0, 0)).unwrap();
                earlier.resize(size).unwrap();
                let part = Part::new(&came, &colors, (0, 0)).unwrap().unwrap();
                earlier.add(part, &window).unwrap();
                if came.more == 0 {
                    break;
                }
            }
            earlier.up = earlier.rows();
            let mut here = String::new();
            let read = |_, cells: &[Cell], _: &[Piece]| {
                here.extend(cells.iter().map(|cell| cell.text.as_str()));
            };
            earlier.read(earlier.up, read).unwrap();
            let here = (here + &screen.concat()).replace(' ', "");
            let is_same = here == wrote;
            assert!(is_same, "run {run}:\n{here}\n{wrote}");
        }
    }
}
