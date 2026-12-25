//! The rows of a terminal from before the window opened its pane.
//!
//! The first picture has only the screen, so that a slow link carries little. When a person scrolls back, the server
//! gives the older rows in parts, from the newest. They stay beside the screen and not in it: nothing can be put before
//! the rows that a terminal has. They go when the terminal has a new size, and the server is asked again.

use kea_term::{Cell, Colors, Error, Screen, View};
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
    /// The newest first.
    parts: Vec<Part>,
    /// So many of their rows are between the first one that shows and the screen.
    pub up: usize,
}

/// Rows that came together. They are in a terminal of their own, which needs far less memory than cells.
pub struct Part {
    screen: Screen,
    view: View,
    height: usize,
    rows: usize,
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
            parts: Vec::new(),
            up: 0,
        }
    }

    pub fn rows(&self) -> usize {
        self.parts.iter().map(|part| part.rows).sum()
    }

    /// The rows above those that show, when the screen has `above` itself.
    pub fn wants(&self, above: u64) -> bool {
        self.more == More::Open && above + ((self.rows() - self.up) as u64) < AHEAD
    }

    /// Rows are on their way, and not for too long.
    pub fn waits(&self) -> bool {
        matches!(self.more, More::Asked(since) if since.elapsed().as_secs_f64() < LATE)
    }

    pub fn add(&mut self, part: Part) {
        self.parts.push(part);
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
