//! One terminal as the window shows it: a copy of its rows, drawn, and what goes to its program.

use std::cell::RefCell;
use std::rc::Rc;

use kea_client::Size;
use kea_term::{Cell, CursorShape, Rgb, View, WheelTo};
use rune::{El, GridRow, Shape, TextStyle, WheelEvent, el, grid, text};

use crate::draw::{self, Cursor, Look, rgb};
use crate::glide::{Glide, NOTCH, Step};
use crate::layout::ROOM;
use crate::order::Did;
use crate::pane::{Contact, Encode, Pane, Tell};
use crate::scrollbar::{Part, ScrollBar};
use crate::sidebar::Shimmer;
use crate::theme::Theme;

/// The most arrow keys for one event of the wheel, so that a flick does not flood a program.
const MOST_ARROWS: usize = 10;

pub struct Terminal {
    pane: Pane,
    /// That fits in its place.
    size: Option<Size>,
    /// As its program reported it, or empty.
    folder: String,
    /// The part of an arrow key that the wheel moved and that was not sent yet.
    wheel: f32,
    drawn: RefCell<Drawn>,
    bar: ScrollBar,
}

/// The terminal as it was last drawn.
#[derive(Default)]
struct Drawn {
    /// Columns and rows.
    size: (u16, u16),
    background: Rgb,
    cursor: Option<kea_term::Cursor>,
    rows: Vec<Row>,
    glide: Glide<Row>,
}

#[derive(Clone)]
struct Row {
    cells: Vec<Cell>,
    /// Rune does not shape a row again while it is the same one.
    drawn: Option<(Option<Cursor>, Rc<GridRow>)>,
}

/// How the pane is shown at this moment.
pub struct Shows<'a> {
    pub theme: &'a Theme,
    pub cell: (f32, f32),
    /// Its keys go to the program, and the window has the focus of the system. Not while its connection is lost.
    pub has_keys: bool,
    /// A cursor that blinks is on.
    pub is_lit: bool,
    /// Text that an input method has not finished, when it goes here.
    pub composed: &'a str,
    /// For the name of an agent that works.
    pub shimmer: Shimmer,
    /// The system wants little motion.
    pub is_calm: bool,
}

impl Terminal {
    pub fn new(pane: Pane) -> Terminal {
        Terminal {
            pane,
            size: None,
            folder: String::new(),
            wheel: 0.0,
            drawn: RefCell::default(),
            bar: ScrollBar::default(),
        }
    }

    /// Takes what is new.
    pub fn take(&mut self) -> Option<(Contact, Option<String>)> {
        let mut shown = self.pane.shown();
        if !std::mem::take(&mut shown.is_new) {
            return None;
        }
        let new = (shown.contact.clone(), shown.trouble.clone());
        self.folder = shown.screen.folder().unwrap_or_default();
        let drawn = self.drawn.get_mut();
        let size = drawn.size;
        let copied = (shown.picture()).and_then(|view| copy(view, drawn));
        drop(shown);
        if drawn.size != size {
            drawn.glide.land();
        }
        if let Err(e) = copied {
            self.pane.tell(Tell::Failed(e.to_string()));
        }
        Some(new)
    }

    /// The look is another one, so every row is drawn again, and the text is in its place.
    pub fn renew(&mut self) {
        let drawn = self.drawn.get_mut();
        drawn.glide.land();
        for row in &mut drawn.rows {
            row.drawn = None;
        }
    }

    /// What [`Screen::folder`] says.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// The row and the column of the cursor, from 1. `None`: it does not show.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        let cursor = self.drawn.borrow().cursor?;
        Some((cursor.row + 1, cursor.col + 1))
    }

    pub fn blinks(&mut self) -> bool {
        self.drawn.get_mut().cursor.is_some_and(|c| c.blinks)
    }

    pub fn trouble(&self) -> impl FnOnce(String) + Send + use<> {
        self.pane.trouble()
    }

    /// The pane has a place for a terminal of this size.
    pub fn fit(&mut self, size: Size) {
        if self.size != Some(size) {
            self.size = Some(size);
            self.pane.resize(size);
        }
    }

    /// Sends what somebody typed. `is_showing`: the pane has its connection.
    pub fn send(&mut self, did: Did, is_showing: bool) {
        self.input(
            match did {
                Did::Text(text) => Box::new(|_| Ok(text.into_bytes())),
                Did::Paste(text) => Box::new(move |screen| screen.paste(&text)),
                Did::Key(key) => Box::new(move |screen| screen.press(&[key])),
                Did::Chose(_) => return,
            },
            is_showing,
        );
    }

    fn input(&mut self, input: Encode, is_showing: bool) {
        let mut shown = self.pane.shown();
        // One types at the end, so it has to show.
        shown.is_new |= shown.screen.scroll_to_end().is_ok();
        self.drawn.get_mut().glide.land();
        shown.trouble = None;
        drop(shown);
        // Another client can have given the pane its size. Who types gets it back.
        let has = self.drawn.get_mut().size;
        if let Some(size) = self.size
            && is_showing
            && has != (size.cols.get(), size.rows.get())
        {
            self.pane.resize(size);
        }
        self.pane.tell(Tell::Input(input));
    }

    /// The wheel or the trackpad over the pane. `height`: of a row.
    pub fn wheel(
        &mut self,
        event: &WheelEvent,
        height: f32,
        is_calm: bool,
        is_showing: bool,
        now: f64,
    ) -> Step {
        let to = self.pane.shown().screen.wheel_to();
        match to {
            Ok(WheelTo::Rows) => {
                let glide = &mut self.drawn.get_mut().glide;
                glide.moved(event, height, is_calm, now);
                return self.look(now);
            }
            Ok(WheelTo::Arrows) => {
                let ticks = event.ticks.filter(|_| !event.precise);
                self.wheel += ticks.map_or(event.dy / height, |ticks| ticks * NOTCH);
                let rows = self.wheel.trunc();
                self.wheel -= rows;
                let name = if rows > 0.0 { "up" } else { "down" };
                let count = (rows.abs() as usize).min(MOST_ARROWS);
                if count > 0
                    && let Ok(key) = name.parse::<kea_term::Key>()
                {
                    self.input(
                        Box::new(move |screen| screen.press(&vec![key; count])),
                        is_showing,
                    );
                }
            }
            // Programs do not get the mouse yet.
            Ok(WheelTo::Mouse) | Err(_) => {}
        }
        Step::default()
    }

    /// Moves the text on, for this frame.
    pub fn look(&mut self, now: f64) -> Step {
        if self.drawn.get_mut().glide.rests() {
            return Step::default();
        }
        let before = self.scroll(now);
        let mut step = self.drawn.get_mut().glide.step(now);
        // At the end of a gesture, the nearest row can be the one before.
        let after = self.scroll(now);
        step.changed |= before || after;
        self.bar.shift(-self.drawn.get_mut().glide.behind());
        step
    }

    /// Shows the rows that the text needs next. They are all here, so this is at once. False: it has them.
    fn scroll(&mut self, now: f64) -> bool {
        let drawn = self.drawn.get_mut();
        let rows = drawn.glide.asks(now, usize::from(drawn.size.1));
        if rows == 0 {
            return false;
        }
        let mut shown = self.pane.shown();
        // The rows that go out as they are now, with what the program wrote since the last frame.
        let fresh = (shown.picture()).and_then(|view| copy(view, drawn));
        let before = shown.screen.place();
        let moved = shown.screen.scroll(rows as isize);
        let (Ok(()), Ok([from, ..]), Ok(()), Ok([to, visible, all])) =
            (fresh, before, moved, shown.screen.place())
        else {
            drawn.glide.ended(now);
            return false;
        };
        let lines = to as i64 - from as i64;
        let count = lines.unsigned_abs() as usize;
        let all_rows = drawn.rows.len();
        let out = match lines > 0 {
            true => 0..count.min(all_rows),
            false => all_rows - count.min(all_rows)..all_rows,
        };
        let out = drawn.rows[out].to_vec();
        let copied = (shown.picture()).and_then(|view| copy(view, drawn));
        drop(shown);
        if let Err(e) = copied {
            self.pane.tell(Tell::Failed(e.to_string()));
        }
        if lines != 0 {
            drawn.glide.scrolled(lines, out, true, now);
            let part = Part {
                before: to,
                shown: visible,
                all,
            };
            let height = drawn.glide.height() * all_rows as f32;
            self.bar.moved(part, height, -drawn.glide.behind());
        }
        if lines != rows {
            drawn.glide.ended(now);
        }
        lines != 0
    }

    /// What is left of a gesture ends.
    pub fn stop(&mut self) {
        self.drawn.get_mut().glide.land();
    }

    /// How far the text went, in points.
    #[cfg(feature = "timing")]
    pub fn place(&self) -> f64 {
        self.drawn.borrow().glide.place()
    }

    /// The colour behind the rows, which a program can choose.
    pub fn background(&self) -> Rgb {
        self.drawn.borrow().background
    }

    /// The rows, in a pane whose title is above them.
    pub fn view(&self, shows: &Shows) -> El {
        let theme = shows.theme;
        let mut drawn = self.drawn.borrow_mut();
        let drawn = &mut *drawn;
        let look = Look {
            font: theme.mono,
            cell: shows.cell,
            behind: drawn.background,
            block: theme.block,
        };
        let (w, h) = look.cell;
        let cursor = drawn.cursor;
        let (cols, _) = drawn.size;
        let is_full = shows.has_keys;
        let is_lit = shows.is_lit || !shows.has_keys;
        let height = drawn.rows.len() as f32 * h;
        let offset = drawn.glide.offset();
        let (first, above, below) = drawn.glide.around();
        // The cursor counts from the first row of the grid.
        let from = above.len() as u16;
        let rows = above.iter_mut().chain(&mut drawn.rows).chain(below);
        let rows = rows.zip(0u16..).map(|(row, y)| {
            let cursor = cursor
                .filter(|c| c.row + from == y && is_lit)
                .map(|c| Cursor {
                    col: c.col,
                    shape: if is_full {
                        c.shape
                    } else {
                        CursorShape::Hollow
                    },
                    color: c.color.unwrap_or(theme.cursor),
                });
            match &row.drawn {
                Some((before, drawn)) if *before == cursor => drawn.clone(),
                _ => {
                    let drawn = Rc::new(draw::row(&row.cells, cursor, &look, Shape::new()));
                    row.drawn = Some((cursor, drawn.clone()));
                    drawn
                }
            }
        });
        let mut cells = grid(cols, w, h, rows.collect()).color(rgb(theme.ink));
        let [top, _, _, left] = ROOM;
        let y = (first - i64::from(from)) as f32 * h;
        let mut composed = None;
        if let Some(c) = cursor.filter(|_| shows.has_keys) {
            // The window of the input method goes there.
            cells = cells.grid_caret(c.col, c.row + from).ime_cursor();
            composed = unfinished(shows, look.font, (c.col, c.row), (left, top));
        }
        el().w_full()
            .h_full()
            .child(
                el().absolute(0.0, top).w_full().h(height).clip_y().child(
                    el().w_full()
                        .h_full()
                        .live_offset(offset)
                        .child(cells.absolute(left, y)),
                ),
            )
            .children(composed)
            .child((self.bar).view(top, shows.is_calm, theme))
    }

    /// What the first cell shows.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        let drawn = self.drawn.borrow();
        Some(drawn.rows.first()?.cells.first()?.text.clone())
    }
}

/// The text that an input method has not finished, over the cell of the cursor. `from`: where the first cell is.
pub fn unfinished(
    shows: &Shows,
    font: TextStyle,
    (col, row): (u16, u16),
    (x, y): (f32, f32),
) -> Option<El> {
    let (w, h) = shows.cell;
    let says = (!shows.composed.is_empty()).then(|| text(shows.composed.to_owned()))?;
    let says = says.font(font).color(rgb(shows.theme.surface));
    let says = says.fill(rgb(shows.theme.cursor));
    Some(says.absolute(x + f32::from(col) * w, y + f32::from(row) * h))
}

fn copy(view: &mut View, to: &mut Drawn) -> Result<(), kea_term::Error> {
    (to.size, to.background, to.cursor) = (view.size()?, view.background(), view.cursor()?);
    let rows = &mut to.rows;
    rows.resize_with(usize::from(to.size.1), || Row {
        cells: Vec::new(),
        drawn: None,
    });
    view.changed(|y, cells| {
        if let Some(row) = rows.get_mut(usize::from(y)) {
            row.cells.clear();
            row.cells.extend_from_slice(cells);
            row.drawn = None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_changed_is_drawn_again() {
        let mut screen = kea_term::Screen::new(2, 2).unwrap();
        let (mut view, mut drawn) = (View::new().unwrap(), Drawn::default());
        let mut show = |output: &str, drawn: &mut Drawn| {
            screen.write(output.as_bytes());
            view.update(&mut screen).unwrap();
            copy(&mut view, drawn).unwrap();
        };
        // The cursor stays on the second row, so only the text can change the first.
        show("a\r\n", &mut drawn);
        for row in &mut drawn.rows {
            let old = GridRow::new(String::new(), Vec::new(), Theme::default().mono);
            row.drawn = Some((None, Rc::new(old)));
        }
        show("", &mut drawn);
        assert!(drawn.rows.iter().all(|row| row.drawn.is_some()));
        show("\x1b7\x1b[Hb\x1b8", &mut drawn);
        assert_eq!(drawn.rows[0].cells[0].text, "b");
        assert!(drawn.rows[0].drawn.is_none());
    }
}
