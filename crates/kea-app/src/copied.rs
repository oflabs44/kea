//! The word "Copied", for a second by the place of what Kea put into the clipboard.

use rune::text::advance;
use rune::{El, el, text};

use crate::draw::{floating, rgb};
use crate::layout::{Rect, TITLE, round};
use crate::machine::On;
use crate::theme::Theme;
use kea_client::PaneId;

/// So long it stays.
pub const STAYS: f64 = 1.0;
const HEIGHT: f32 = 24.0;
const PAD: f32 = 8.0;
/// Between the word and the point that it is for.
const GAP: f32 = 6.0;

/// What was copied last, while the word is there.
pub struct Copied {
    /// It stays inside this pane. `None`: it is of no pane.
    pub of: Option<On<PaneId>>,
    /// In the window.
    pub at: (f32, f32),
    pub until: f64,
}

/// Above the point and to its right, and inside `room`, below its title. It hears no mouse.
pub fn view((x, y): (f32, f32), room: Rect, theme: &Theme) -> El {
    let theme = theme.on(&theme.grounds.floats);
    let width = advance("Copied", theme.font).ceil() + 2.0 * PAD;
    let above = y - GAP - HEIGHT;
    let y = if above < room.y + TITLE {
        y + GAP
    } else {
        above
    };
    let x = (x + GAP).min(room.x + room.w - width - GAP).max(room.x);
    let y = y.min(room.y + room.h - HEIGHT).max(room.y);
    let says = text("Copied").font(theme.font).color(rgb(theme.ink));
    let card = el().w_full().h_full().center().child(says.nowrap());
    let card = floating(card, &theme).radius(round::CONTROL);
    el().absolute(x, y).size(width, HEIGHT).child(card)
}
