//! The wheel slides the text. Neovim moves it by whole rows and says how far, and the window moves it there from
//! where it was.
//!
//! Adapted from Kea v1 (`src/glide.rs`, see `NOTICE.md`).

use rune::live::Binding;
use rune::{Curve, Easing, Live};

/// The slide of one grid. Its rows are drawn `total` rows down in a layer that `offset` moves `total` rows up on an
/// eased curve. When Neovim scrolls by `n` rows, `total` grows by `n`: the rows move down at once and the layer
/// follows, so the text starts where it was. Another scroll goes on from where the text is.
pub struct Glide<R> {
    offset: Live<[f32; 2]>,
    /// How long it slides, in seconds.
    lasts: f64,
    total: i64,
    state: Slide<R>,
}

#[derive(Debug, PartialEq)]
enum Slide<R> {
    /// The text is in its place.
    Resting,
    Sliding {
        /// On the clock of the window.
        until: f64,
        /// How far from its place the text was when it began, in rows, or less.
        far: f64,
        /// The rows that scrolled out, which show while it slides. The nearest to the grid are the last ones above
        /// and the first ones below.
        above: Vec<R>,
        below: Vec<R>,
    },
}

impl<R> Default for Glide<R> {
    fn default() -> Self {
        Glide {
            offset: Live::new([0.0, 0.0]),
            lasts: 0.0,
            total: 0,
            state: Slide::Resting,
        }
    }
}

impl<R> Glide<R> {
    /// Where the layer is. `is_calm`: the system wants little motion, so it is there at once.
    pub fn offset(&self, is_calm: bool) -> Binding<[f32; 2]> {
        match is_calm {
            true => (&self.offset).into(),
            false => (self.offset).smooth_with(Curve::tween(self.lasts as f32, Easing::EASE_OUT)),
        }
    }

    /// The row of the layer where the grid begins, and the rows to draw above and below the grid.
    pub fn around(&mut self) -> (i64, &mut [R], &mut [R]) {
        match &mut self.state {
            Slide::Resting => (self.total, &mut [], &mut []),
            Slide::Sliding { above, below, .. } => (self.total, above, below),
        }
    }

    /// The text of a grid of `rows` rows moved up by `lines` (down when negative), and `out` left it, from top to
    /// bottom. `height`: of a row. `lasts`: how long it slides, in seconds. What would leave a hole in the picture lands at once: the text would be further
    /// from its place than the rows around it reach.
    pub fn scroll(
        &mut self,
        lines: i64,
        out: Vec<R>,
        rows: usize,
        now: f64,
        height: f32,
        lasts: f64,
    ) {
        let n = lines.unsigned_abs() as usize;
        let (mut above, mut below, left) = match std::mem::replace(&mut self.state, Slide::Resting)
        {
            Slide::Resting => (Vec::new(), Vec::new(), 0.0),
            // The curve is always ahead of a straight line.
            Slide::Sliding {
                until,
                far,
                above,
                below,
            } => (
                above,
                below,
                far * ((until - now) / self.lasts).clamp(0.0, 1.0),
            ),
        };
        let far = left + lines as f64;
        if out.len() != n || far.abs() >= rows as f64 {
            self.land();
            return;
        }
        if lines > 0 {
            above.extend(out);
            // They came into the grid.
            below.drain(..n.min(below.len()));
        } else {
            above.truncate(above.len().saturating_sub(n));
            below.splice(0..0, out);
        }
        above.drain(..above.len().saturating_sub(rows));
        below.truncate(rows);
        self.total += lines;
        self.lasts = lasts;
        self.state = Slide::Sliding {
            until: now + lasts,
            far,
            above,
            below,
        };
        self.offset.set([0.0, -(self.total as f32) * height]);
    }

    /// Ends a slide whose time is up, which draws the same. Gives whether it did, and when the slide ends. Not in a
    /// frame in which the text scrolled: a slide must begin from where the layer is drawn.
    pub fn settle(&mut self, now: f64) -> (bool, Option<f64>) {
        match self.state {
            Slide::Resting => (false, None),
            Slide::Sliding { until, .. } if now < until => (false, Some(until)),
            Slide::Sliding { .. } => {
                self.land();
                (true, None)
            }
        }
    }

    /// The text is in its place, at once.
    pub fn land(&mut self) {
        self.state = Slide::Resting;
        if self.total != 0 {
            self.total = 0;
            self.offset.snap([0.0, 0.0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 20.0;
    const SLIDE: f64 = 0.135;

    /// Rows are letters. Where the row `at` of the grid is with the layer at `layer`, and the rows around the grid.
    fn row(glide: &mut Glide<char>, at: i64, layer: f32) -> f32 {
        (glide.total + at) as f32 + layer / H
    }
    fn around(glide: &mut Glide<char>) -> (String, String) {
        let (_, above, below) = glide.around();
        (above.iter().collect(), below.iter().collect())
    }
    fn scroll(glide: &mut Glide<char>, lines: i64, out: &str, now: f64) {
        glide.scroll(lines, out.chars().collect(), 5, now, H, SLIDE);
    }

    #[test]
    fn the_text_begins_where_it_was_and_ends_in_its_place() {
        let mut glide = Glide::default();
        // `abcde` becomes `cdefg`.
        scroll(&mut glide, 2, "ab", 1.0);
        // `c` is the first row now, and was the third.
        assert_eq!(row(&mut glide, 0, 0.0), 2.0);
        let layer = glide.offset.get()[1];
        assert_eq!(row(&mut glide, 0, layer), 0.0);
        assert_eq!(around(&mut glide), ("ab".into(), "".into()));
        // Back by three, before it is there: `zabcd`.
        scroll(&mut glide, -3, "efg", 1.05);
        assert_eq!(row(&mut glide, 3, layer), 0.0);
        assert_eq!(around(&mut glide), ("".into(), "efg".into()));
        // It ends once, and draws the same then.
        assert_eq!(glide.settle(1.1), (false, Some(1.05 + SLIDE)));
        let layer = glide.offset.get()[1];
        assert_eq!(row(&mut glide, 0, layer), 0.0);
        assert_eq!(glide.settle(1.05 + SLIDE), (true, None));
        assert_eq!((glide.total, glide.offset.get()), (0, [0.0, 0.0]));
        assert_eq!(glide.settle(2.0), (false, None));
    }

    #[test]
    fn it_lands_when_the_rows_around_it_would_not_fill_the_picture() {
        let mut glide = Glide::default();
        scroll(&mut glide, 5, "abcde", 1.0);
        assert_eq!(glide.state, Slide::Resting);
        // Slowly, it slides for as long as one likes.
        for step in 0..20 {
            scroll(&mut glide, 2, "ab", 1.0 + 0.1 * f64::from(step));
            assert_ne!(glide.state, Slide::Resting);
        }
        // Not when the text is behind by more than the grid.
        scroll(&mut glide, 2, "ab", 3.0);
        scroll(&mut glide, 2, "ab", 3.0);
        scroll(&mut glide, 2, "ab", 3.0);
        assert_eq!(glide.state, Slide::Resting);
        assert_eq!(glide.offset.get(), [0.0, 0.0]);
    }
}
