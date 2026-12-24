//! The window: it draws the pane, and gives it the keys.

use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;
use std::time::Duration;

use kea_client::{PaneName, Profile, Size};
use kea_term::{Cell, CursorShape, Rgb, View, WheelTo};
use rune::text::{advance, measure};
use rune::{
    App, AppSpec, Chrome, Cx, El, GridRow, Ime, KeyEvent, KeyboardDispatch, Tx, WheelEvent, el,
    grid, text,
};

use crate::draw::{self, Cursor, Look, rgb};
use crate::keys::{Typed, typed};
use crate::pane::{Contact, Pane, Tell};
use crate::theme::Theme;

/// The rows for one notch of a wheel.
const NOTCH: f32 = 3.0;
/// The most arrow keys for one event of the wheel, so that a flick does not flood a program.
const MOST_ARROWS: usize = 10;
/// A cursor that blinks stays on so long after a key, and then so long off and on, in seconds.
const STAYS: f64 = 0.6;
const BLINK: f64 = 0.53;

/// A frame waits so long for the answer of the program to a key. Without this, a frame with nothing new
/// comes first, and the answer waits for the one after it.
const ANSWER: Duration = Duration::from_millis(8);
/// The window says that it connects only after this time, in seconds. Mostly it has done so before.
const SLOW: f64 = 0.3;
/// Until somebody types again.
const INPUT_DROPPED: &str = "Some of the input did not reach the program.";

pub struct Window {
    pane: Pane,
    theme: Theme,
    /// That fits in the window. `None` until the first layout.
    size: Option<Size>,
    pub contact: Contact,
    /// Some of the last input did not reach the program.
    input_dropped: bool,
    terminal: RefCell<Terminal>,
    /// Text that an input method has not finished. Empty: none.
    composed: String,
    /// The part of a row that the wheel moved and that did not scroll yet.
    wheel: f32,
    /// The last key, on the clock of the window. The cursor blinks from here.
    typed_at: f64,
    is_lit: bool,
    /// It has been connecting for [`SLOW`].
    is_slow: bool,
}

/// The terminal as it was last drawn.
#[derive(Default)]
struct Terminal {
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

/// Until the window closes.
pub fn run(profile: Profile, pane: PaneName) -> Result<(), String> {
    let theme = Theme::default();
    let mut spec = AppSpec::without_init("Kea", (1000.0, 660.0), view);
    spec.poll = Some(poll);
    // A key goes to the program when it comes, and not with the next frame.
    let app = App::new(spec).keyboard_dispatch(KeyboardDispatch::Immediate);
    // On a Mac, the title bar of the system. Without this, its buttons are on top of the first row.
    let app = app.chrome(Chrome {
        full_size_content: false,
        ..Chrome::DEFAULT
    });
    let handle = app.handle();
    let pane = Pane::open(profile, pane, theme.terminal(), move || {
        #[cfg(not(feature = "timing"))]
        handle.update_urgent(|_, _| {});
        #[cfg(feature = "timing")]
        crate::timing::wake(&handle);
    })?;
    let window = Window {
        pane,
        theme,
        size: None,
        contact: Contact::Connecting,
        input_dropped: false,
        terminal: RefCell::default(),
        composed: String::new(),
        wheel: 0.0,
        typed_at: 0.0,
        is_lit: true,
        is_slow: false,
    };
    #[cfg(feature = "timing")]
    let app = crate::timing::watch(app);
    // Rune reads arguments of its own if it gets none here.
    app.args([])
        .with_state(window)
        .on_key_capture(on_key)
        .on_ime(on_ime)
        .run();
    Ok(())
}

/// Takes what is new, before each frame. So a program that writes a lot costs one update for each
/// frame.
fn poll(s: &mut Window, now: f64, tx: &mut Tx) -> bool {
    let terminal = s.terminal.get_mut();
    let mut shown = s.pane.shown();
    let is_new = std::mem::take(&mut shown.is_new);
    if is_new {
        s.contact = shown.contact.clone();
        s.input_dropped = shown.input_dropped;
        let copied = shown.picture().and_then(|view| copy(view, terminal));
        drop(shown);
        if let Err(e) = copied {
            s.pane.tell(Tell::Failed(e.to_string()));
        }
    } else {
        drop(shown);
    }
    let blinks = terminal.cursor.is_some_and(|c| c.blinks);
    let (is_lit, next) = blink(s.typed_at, now);
    if blinks {
        tx.wake_at(next);
    }
    let was_lit = std::mem::replace(&mut s.is_lit, is_lit || !blinks);
    let connects = s.contact == Contact::Connecting;
    if connects && now < SLOW {
        tx.wake_at(SLOW);
    }
    let was_slow = std::mem::replace(&mut s.is_slow, connects && now >= SLOW);
    is_new || was_lit != s.is_lit || was_slow != s.is_slow
}

fn copy(view: &mut View, to: &mut Terminal) -> Result<(), kea_term::Error> {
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

/// Whether a cursor that blinks is lit, and when that changes.
fn blink(typed_at: f64, now: f64) -> (bool, f64) {
    let start = typed_at + STAYS;
    if now < start {
        return (true, start);
    }
    let turn = ((now - start) / BLINK).floor();
    (turn % 2.0 == 1.0, start + (turn + 1.0) * BLINK)
}

/// The width of a character and the height of a row.
fn cell(theme: &Theme) -> (f32, f32) {
    let (_, height) = measure("M", &[], theme.font, None);
    (advance("M", theme.font), height)
}

fn view(s: &Window, cx: &mut Cx<Window>) -> El {
    let theme = &s.theme;
    let mut terminal = s.terminal.borrow_mut();
    let look = Look {
        font: theme.font,
        cell: cell(theme),
        behind: terminal.background,
    };
    let (w, h) = look.cell;
    let cursor = terminal.cursor;
    let (cols, _) = terminal.size;
    let drawn = (terminal.rows.iter_mut().zip(0..)).map(|(row, y)| {
        let cursor = cursor.filter(|c| c.row == y && s.is_lit).map(|c| Cursor {
            col: c.col,
            shape: match cx.window_focused() && s.contact == Contact::Showing {
                true => c.shape,
                false => CursorShape::Hollow,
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
    let mut cells = grid(cols, w, h, drawn.collect()).color(rgb(theme.text));
    let mut composed = None;
    if let Some(c) = cursor {
        // The window of the input method goes there.
        cells = cells.grid_caret(c.col, c.row).ime_cursor();
        if !s.composed.is_empty() {
            let at = (f32::from(c.col) * w, f32::from(c.row) * h);
            let unfinished = text(s.composed.clone())
                .font(theme.font)
                .color(rgb(look.behind))
                .fill(rgb(theme.cursor));
            composed = Some(unfinished.absolute(theme.margin + at.0, theme.margin + at.1));
        }
    }
    let notice = match &s.contact {
        Contact::Connecting if s.is_slow => Some("Connecting…"),
        Contact::Showing if s.input_dropped => Some(INPUT_DROPPED),
        Contact::Connecting | Contact::Showing => None,
        Contact::Over(why) => Some(why.as_str()),
    };
    el().w_full()
        .h_full()
        .clip_x()
        .clip_y()
        // A terminal does not fade between two screens.
        .instant_changes()
        .fill(rgb(look.behind))
        .on_layout_tx(fit)
        .on_wheel(on_wheel)
        .child(cells.absolute(theme.margin, theme.margin))
        .children(composed)
        .children(notice.map(|notice| {
            let line = el()
                .w_full()
                .padding(theme.margin)
                .fill(rgb(theme.notice_background))
                .child(
                    text(notice.to_owned())
                        .font(theme.font)
                        .color(rgb(theme.notice_text)),
                );
            rune::col()
                .w_full()
                .h_full()
                .child(rune::spacer())
                .child(line)
        }))
}

/// The pane takes the size of the window.
fn fit(s: &mut Window, [_, _, width, height]: [f32; 4], tx: &mut Tx) {
    // The next output draws it.
    tx.live_only();
    let (w, h) = cell(&s.theme);
    let count = |room: f32, one: f32| {
        // As a cast stops at the limits of the type, only 0 is left to avoid.
        NonZeroU16::new(((room - 2.0 * s.theme.margin) / one) as u16).unwrap_or(NonZeroU16::MIN)
    };
    let size = Size {
        cols: count(width, w),
        rows: count(height, h),
        cell_width: (w * tx.scale()).round() as u16,
        cell_height: (h * tx.scale()).round() as u16,
    };
    if s.size != Some(size) {
        s.size = Some(size);
        s.pane.tell(Tell::Resize(size));
    }
}

fn on_key(s: &mut Window, event: &KeyEvent, tx: &mut Tx) -> bool {
    #[cfg(feature = "timing")]
    crate::timing::pressed(tx);
    match typed(event) {
        None => return false,
        Some(Typed::Copy) => {}
        Some(Typed::Paste) => tx.read_clipboard(|s: &mut Window, content, tx| {
            let text = content.text();
            if !text.is_empty() {
                s.send(|screen| screen.paste(text), tx);
            }
        }),
        Some(Typed::Text(text)) => s.send(|_| Ok(text.into_bytes()), tx),
        Some(Typed::Key(key)) => s.send(|screen| screen.press(&[key]), tx),
    }
    true
}

fn on_ime(s: &mut Window, ime: &Ime, tx: &mut Tx) -> bool {
    match ime {
        Ime::Preedit(text, ..) => s.composed.clone_from(text),
        Ime::Commit(text) => {
            s.composed.clear();
            s.send(|_| Ok(text.clone().into_bytes()), tx);
        }
        Ime::Enabled | Ime::Disabled => s.composed.clear(),
        Ime::Select(_) => return false,
    }
    true
}

fn on_wheel(s: &mut Window, event: WheelEvent, tx: &mut Tx) -> bool {
    s.wheel += match event.ticks {
        Some(notches) if !event.precise => notches * NOTCH,
        _ => event.dy / cell(&s.theme).1,
    };
    let rows = s.wheel.trunc();
    s.wheel -= rows;
    if rows == 0.0 {
        tx.live_only();
        return true;
    }
    let mut shown = s.pane.shown();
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
                s.send(|screen| screen.press(&vec![key; count]), tx);
            }
        }
        // Programs do not get the mouse yet.
        Ok(WheelTo::Mouse) | Err(_) => {}
    }
    true
}

impl Window {
    /// What the first cell shows.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        Some(
            self.terminal
                .borrow()
                .rows
                .first()?
                .cells
                .first()?
                .text
                .clone(),
        )
    }

    /// Sends what somebody typed.
    fn send(
        &mut self,
        input: impl FnOnce(&kea_term::Screen) -> Result<Vec<u8>, kea_term::Error>,
        tx: &mut Tx,
    ) {
        let mut shown = self.pane.shown();
        let Ok(input) = input(&shown.screen) else {
            // There was no memory for it.
            return;
        };
        // One types at the end, so it has to show.
        shown.is_new |= shown.screen.scroll_to_end().is_ok();
        shown.input_dropped = false;
        drop(shown);
        #[cfg(not(feature = "timing"))]
        tx.hold_frame(ANSWER);
        #[cfg(feature = "timing")]
        tx.hold_frame(crate::timing::hold().unwrap_or(ANSWER));
        self.typed_at = tx.clock();
        // Another client can have given the pane its size. Who types gets it back.
        let pane = self.terminal.get_mut().size;
        if let Some(size) = self.size
            && self.contact == Contact::Showing
            && pane != (size.cols.get(), size.rows.get())
        {
            self.pane.tell(Tell::Resize(size));
        }
        self.pane.tell(Tell::Input(input));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_changed_is_drawn_again() {
        let mut screen = kea_term::Screen::new(2, 2).unwrap();
        let (mut view, mut terminal) = (View::new().unwrap(), Terminal::default());
        let mut show = |output: &str, terminal: &mut Terminal| {
            screen.write(output.as_bytes());
            view.update(&mut screen).unwrap();
            copy(&mut view, terminal).unwrap();
        };
        // The cursor stays on the second row, so only the text can change the first.
        show("a\r\n", &mut terminal);
        for row in &mut terminal.rows {
            let drawn = GridRow::new(String::new(), Vec::new(), Theme::default().font);
            row.drawn = Some((None, Rc::new(drawn)));
        }
        show("", &mut terminal);
        assert!(terminal.rows.iter().all(|row| row.drawn.is_some()));
        show("\x1b7\x1b[Hb\x1b8", &mut terminal);
        assert_eq!(terminal.rows[0].cells[0].text, "b");
        assert!(terminal.rows[0].drawn.is_none());
    }

    #[test]
    fn a_cursor_stays_on_while_one_types_and_then_blinks() {
        assert_eq!(blink(10.0, 10.5), (true, 10.6));
        assert!(!blink(10.0, 10.7).0);
        assert!(blink(10.0, 10.6 + 0.6).0);
        assert!(!blink(10.0, 10.6 + 1.1).0);
    }
}
