//! The bar that says which part of a file, or of the output of a program, one sees. It is there only while that
//! part moves, and then it fades. It takes no room, and the mouse goes through it.

use std::time::Duration;

use rune::{Anim, Curve, Easing, El, Live, el, row, spacer};

use crate::draw::rgb;
use crate::editor::look::mix;
use crate::theme::Theme;

const WIDTH: f32 = 4.0;
/// From the edge of the pane.
const GAP: f32 = 3.0;
/// So that one finds it also in a long file.
const LEAST: f32 = 28.0;
/// How long it stays, and how long it fades.
const STAYS: Duration = Duration::from_millis(700);
const FADES: f32 = 0.25;

/// What one sees: `shown` lines of `all`, after the first `before` ones.
#[derive(Debug, Clone, Copy, Default)]
pub struct Part {
    pub before: u64,
    pub shown: u64,
    pub all: u64,
}

pub struct ScrollBar {
    part: Part,
    /// Of the pane's rows together, in points.
    height: f32,
    /// Where it begins.
    top: Live<[f32; 2]>,
    opacity: Live<f32>,
}

impl Default for ScrollBar {
    fn default() -> Self {
        ScrollBar {
            part: Part::default(),
            height: 0.0,
            top: Live::new([0.0; 2]),
            opacity: Live::new(0.0),
        }
    }
}

impl ScrollBar {
    /// `height`: of the pane's rows together. `by`: the text is drawn so many rows after its place.
    pub fn moved(&mut self, part: Part, height: f32, by: f64) {
        (self.part, self.height) = (part, height);
        self.shift(by);
        self.opacity.pulse(1.0, 0.0, STAYS);
    }

    /// The text moved between two rows.
    pub fn shift(&self, by: f64) {
        self.top.snap([0.0, self.part.place(self.height, by).0]);
    }

    /// Where it begins, and how long it is.
    #[cfg(test)]
    pub fn place(&self, by: f64) -> (f32, f32) {
        self.part.place(self.height, by)
    }

    /// In a pane whose rows begin at `top`. `is_calm`: the system wants little motion.
    pub fn view(&self, top: f32, is_calm: bool, theme: &Theme) -> El {
        let (_, size) = self.part.place(self.height, 0.0);
        let fade = match is_calm {
            true => Anim::INSTANT,
            false => Curve::tween(FADES, Easing::EASE_OUT).into(),
        };
        let opacity = self.opacity.smooth_with(Anim::INSTANT).rest_with(fade);
        let bar = el().size(WIDTH, size).radius(WIDTH / 2.0);
        row()
            .absolute(0.0, top)
            .live_offset(&self.top)
            .w_full()
            .pr(GAP)
            .live_opacity(opacity)
            .child(spacer())
            .child(bar.fill(rgb(mix(theme.quiet, theme.surface, 0.5))))
    }
}

impl Part {
    /// Where the bar begins, and how long it is. Without anything to scroll there is none.
    fn place(self, height: f32, by: f64) -> (f32, f32) {
        if self.shown >= self.all {
            return (0.0, 0.0);
        }
        let size = (height * self.shown as f32 / self.all as f32)
            .max(LEAST)
            .min(height);
        let hidden = (self.all - self.shown) as f32;
        (
            (height - size) * ((self.before as f64 + by) as f32 / hidden).clamp(0.0, 1.0),
            size,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_reaches_both_ends_and_stays_large_enough() {
        let place = |before, shown, all| Part { before, shown, all }.place(400.0, 0.0);
        assert_eq!(place(0, 50, 100), (0.0, 200.0));
        assert_eq!(place(50, 50, 100), (200.0, 200.0));
        assert_eq!(place(99_950, 50, 100_000), (400.0 - LEAST, LEAST));
        assert_eq!(place(0, 50, 50), (0.0, 0.0));
    }
}
