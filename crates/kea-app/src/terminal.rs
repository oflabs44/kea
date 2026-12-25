//! One terminal as the window shows it: a copy of its rows, drawn, and what goes to its program.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use kea_client::{PaneId, ProgramId, Size};
use kea_term::{Cell, CursorShape, Rgb, View, WheelTo};
use rune::{El, GridRow, el, grid, text};

use crate::draw::{self, Cursor, Look, rgb};
use crate::layout::ROOM;
use crate::machine::On;
use crate::pane::{Contact, Encode, Pane, Tell};
use crate::sidebar::Shimmer;
use crate::theme::Theme;

/// The most arrow keys for one event of the wheel, so that a flick does not flood a program.
const MOST_ARROWS: usize = 10;
/// The pane says that it waits only after this time, in seconds. Mostly it is over before.
const SLOW: f64 = 0.3;

pub struct Terminal {
    pub id: On<PaneId>,
    /// An empty pane can get one after another.
    pub program: ProgramId,
    pane: Pane,
    /// That fits in its place.
    size: Option<Size>,
    contact: Contact,
    trouble: Option<String>,
    /// As its program reported it, or empty.
    folder: String,
    waits: Waits,
    /// Since when, on the clock of the window.
    since: f64,
    /// It has been waiting for [`SLOW`].
    is_slow: bool,
    /// The part of a row that the wheel moved and that did not scroll yet.
    wheel: f32,
    drawn: RefCell<Drawn>,
}

/// For what the pane waits.
#[derive(Clone, Copy, PartialEq)]
pub enum Waits {
    Nothing,
    /// The first screen.
    Screen,
    /// The end of its programs.
    End,
}

/// The terminal as it was last drawn.
#[derive(Default)]
struct Drawn {
    /// Columns and rows.
    size: (u16, u16),
    background: Rgb,
    cursor: Option<kea_term::Cursor>,
    rows: Vec<Row>,
}

struct Row {
    cells: Vec<Cell>,
    /// Rune does not shape a row again while it is the same one.
    drawn: Option<(Option<Cursor>, Rc<GridRow>)>,
}

/// How the pane is shown at this moment.
pub struct Shows<'a> {
    pub theme: &'a Theme,
    pub cell: (f32, f32),
    /// Its keys go to the program, and the window has the focus of the system.
    pub has_keys: bool,
    /// A cursor that blinks is on.
    pub is_lit: bool,
    /// Text that an input method has not finished, when it goes here.
    pub composed: &'a str,
    /// For the name of an agent that works.
    pub shimmer: Shimmer,
}

impl Terminal {
    pub fn new(id: On<PaneId>, program: ProgramId, pane: Pane, now: f64) -> Terminal {
        Terminal {
            id,
            program,
            pane,
            size: None,
            contact: Contact::Connecting,
            trouble: None,
            folder: String::new(),
            waits: Waits::Screen,
            since: now,
            is_slow: false,
            wheel: 0.0,
            drawn: RefCell::default(),
        }
    }

    /// Takes what is new, and says if there was something.
    pub fn take(&mut self) -> bool {
        let mut shown = self.pane.shown();
        if !std::mem::take(&mut shown.is_new) {
            return false;
        }
        self.contact = shown.contact.clone();
        self.trouble.clone_from(&shown.trouble);
        self.folder = shown.screen.folder().unwrap_or_default();
        let copied = (shown.picture()).and_then(|view| copy(view, self.drawn.get_mut()));
        drop(shown);
        if let Err(e) = copied {
            self.pane.tell(Tell::Failed(e.to_string()));
        }
        true
    }

    /// Whether what it says about its waiting changed, and when that changes next.
    pub fn wait(&mut self, is_ending: bool, now: f64) -> (bool, Option<f64>) {
        let waits = match self.contact {
            _ if is_ending => Waits::End,
            Contact::Connecting => Waits::Screen,
            Contact::Showing | Contact::Lost(_) | Contact::Over(_) => Waits::Nothing,
        };
        if waits != self.waits {
            (self.waits, self.since) = (waits, now);
        }
        let due = self.since + SLOW;
        let is_slow = waits != Waits::Nothing && now >= due;
        let was_slow = std::mem::replace(&mut self.is_slow, is_slow);
        let next = (waits != Waits::Nothing && !is_slow).then_some(due);
        (is_slow != was_slow, next)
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

    /// Sends what somebody typed.
    pub fn send(&mut self, input: Encode) {
        let mut shown = self.pane.shown();
        // One types at the end, so it has to show.
        shown.is_new |= shown.screen.scroll_to_end().is_ok();
        shown.trouble = None;
        drop(shown);
        // Another client can have given the pane its size. Who types gets it back.
        let has = self.drawn.get_mut().size;
        if let Some(size) = self.size
            && self.contact == Contact::Showing
            && has != (size.cols.get(), size.rows.get())
        {
            self.pane.resize(size);
        }
        self.pane.tell(Tell::Input(input));
    }

    /// Scrolls by so many rows. Down is more than 0. False: not by a whole row yet.
    pub fn scroll(&mut self, rows: f32) -> bool {
        self.wheel += rows;
        let rows = self.wheel.trunc();
        self.wheel -= rows;
        if rows == 0.0 {
            return false;
        }
        let mut shown = self.pane.shown();
        match shown.screen.wheel_to() {
            // Down moves the rows down, so older ones come.
            Ok(WheelTo::Rows) => {
                shown.is_new |= shown.screen.scroll(-rows as isize).is_ok();
            }
            Ok(WheelTo::Arrows) => {
                drop(shown);
                let name = if rows > 0.0 { "up" } else { "down" };
                let count = (rows.abs() as usize).min(MOST_ARROWS);
                if let Ok(key) = name.parse::<kea_term::Key>() {
                    self.send(Box::new(move |screen| screen.press(&vec![key; count])));
                }
            }
            // Programs do not get the mouse yet.
            Ok(WheelTo::Mouse) | Err(_) => {}
        }
        true
    }

    /// The colour behind the rows, which a program can choose.
    pub fn background(&self) -> Rgb {
        self.drawn.borrow().background
    }

    /// What went wrong last.
    #[cfg(test)]
    pub fn says(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// What Kea says at the bottom of the pane.
    pub fn notice(&self) -> Option<Cow<'_, str>> {
        let says = match (&self.contact, self.waits) {
            // Nothing else: how its program ended would only flash before the pane goes.
            (_, Waits::End) => self.is_slow.then_some("Ending what runs here…"),
            (_, Waits::Screen) if self.is_slow => Some("Connecting…"),
            (Contact::Lost(why) | Contact::Over(why), _) => {
                return Some(match &self.trouble {
                    Some(trouble) => format!("{}. {trouble}", why.trim_end_matches('.')).into(),
                    None => why.into(),
                });
            }
            _ => self.trouble.as_deref(),
        };
        says.map(Cow::from)
    }

    /// The rows, in a pane whose title is above them.
    pub fn view(&self, shows: &Shows) -> El {
        let theme = shows.theme;
        let mut drawn = self.drawn.borrow_mut();
        let look = Look {
            font: theme.mono,
            cell: shows.cell,
            behind: drawn.background,
        };
        let (w, h) = look.cell;
        let cursor = drawn.cursor;
        let (cols, _) = drawn.size;
        let is_full = shows.has_keys && self.contact == Contact::Showing;
        let is_lit = shows.is_lit || !shows.has_keys;
        let rows = (drawn.rows.iter_mut().zip(0..)).map(|(row, y)| {
            let cursor = cursor.filter(|c| c.row == y && is_lit).map(|c| Cursor {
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
                    let drawn = Rc::new(draw::row(&row.cells, cursor, &look));
                    row.drawn = Some((cursor, drawn.clone()));
                    drawn
                }
            }
        });
        let mut cells = grid(cols, w, h, rows.collect()).color(rgb(theme.ink));
        let [top, _, _, left] = ROOM;
        let mut composed = None;
        if let Some(c) = cursor.filter(|_| shows.has_keys) {
            // The window of the input method goes there.
            cells = cells.grid_caret(c.col, c.row).ime_cursor();
            if !shows.composed.is_empty() {
                let at = (f32::from(c.col) * w, f32::from(c.row) * h);
                let unfinished = text(shows.composed.to_owned())
                    .font(theme.mono)
                    .color(rgb(look.behind))
                    .fill(rgb(theme.cursor));
                composed = Some(unfinished.absolute(left + at.0, top + at.1));
            }
        }
        el().w_full()
            .h_full()
            .child(cells.absolute(left, top))
            .children(composed)
    }

    pub fn contact(&self) -> &Contact {
        &self.contact
    }

    /// What the first cell shows.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        let drawn = self.drawn.borrow();
        Some(drawn.rows.first()?.cells.first()?.text.clone())
    }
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
