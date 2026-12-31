//! One terminal as the window shows it: a copy of its rows, drawn, and what goes to its program.

use std::cell::RefCell;
use std::rc::Rc;

use kea_client::{PaneId, Size};
use kea_term::{
    Cell, Copied, CursorShape, MouseAction, MouseButton, MouseEvent, Name, Piece, Rgb, WheelTo,
};
use rune::{
    Cursor as Pointer, Drag, El, GesturePhase, GridRow, Mods, Phase, PointerButton, Shape,
    TextStyle, WheelEvent, el, grid, text,
};

use crate::draw::{self, Cursor, Look, Selected, rgb};
use crate::editor::talk::Said;
use crate::glide::{Glide, NOTCH, Step};
use crate::image;
use crate::layout::{ROOM, Rect, TITLE};
use crate::links::{self, Hand, Letter};
use crate::machine::On;
use crate::order::Did;
use crate::pane::{Contact, Encode, Pane, Seen, Shown, Tell};
use crate::scrollbar::{Part, ScrollBar};
use crate::select::{Place, Unit};
use crate::theme::Theme;

/// The most arrow keys, or steps of the wheel, for one event, so that a flick does not flood a program.
const MOST_STEPS: usize = 10;
/// After so many seconds without an event, the next one of a trackpad is a new gesture, also where the system does not
/// say that it began.
const PAUSE: f64 = 0.2;
/// A press that moves less than this, in points, is a click.
const CLICK: f32 = 4.0;
/// The rows in a second when a drag is one row over the edge, and the most. Further out it is more than evenly
/// faster, because there is little room between a pane and the edge of the display.
const PULL: f64 = 15.0;
const MOST_PULL: f64 = 240.0;

pub struct Terminal {
    /// What went wrong. A key takes it away.
    pub said: RefCell<Said>,
    pane: Pane,
    /// That fits in its place.
    size: Option<Size>,
    /// As its program reported it, or empty.
    folder: String,
    wheel: Wheel,
    button: Button,
    /// The cell where the program heard last of the mouse: the column and the row.
    pointed: (f32, f32),
    /// The size of a cell when the mouse was last here.
    cell: (f32, f32),
    drawn: RefCell<Drawn>,
    bar: ScrollBar,
    pub links: Hand,
}

/// A button of the mouse that went down in the pane.
#[derive(Debug, Clone, Copy)]
enum Button {
    /// None, or it is for Kea, which selects with it ([`Shown::held`]).
    Kea,
    /// It is down, and the program heard of it. So it hears of all until it is up, also outside the pane.
    Program(MouseButton),
    /// It went down on this image, and nobody heard of it. When the mouse moves, the press is given on, as if there were
    /// no image. Else the image opens when the button is up.
    Image(Name, Mouse),
}

/// What somebody took with the mouse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Took {
    /// They selected it.
    Text(String),
    /// They clicked on it.
    Image(Name),
}

/// The wheel or the trackpad over the pane.
struct Wheel {
    /// Who has the gesture. `None`: it was for somebody who does not take it any more, so its rest is for nobody.
    to: Option<WheelTo>,
    /// The time of the last event.
    at: f64,
    /// The parts of a step that were not sent yet: to the side, and up.
    rest: [f32; 2],
}

impl Wheel {
    /// Whether this event is for `to`, who would get a new gesture now.
    fn turns(&mut self, event: &WheelEvent, to: WheelTo, now: f64) -> bool {
        let begins = event.phase == GesturePhase::Began && !event.momentum;
        let is_new = !event.precise || begins || now - self.at > PAUSE;
        self.at = now;
        if self.to != Some(to) {
            self.rest = [0.0; 2];
            self.to = is_new.then_some(to);
        }
        self.to.is_some()
    }

    /// The whole steps to the side and up, with these.
    fn steps(&mut self, more: [f32; 2]) -> [f32; 2] {
        let mut steps = [0.0; 2];
        for ((rest, more), steps) in self.rest.iter_mut().zip(more).zip(&mut steps) {
            *rest += more;
            *steps = rest.trunc();
            *rest -= *steps;
        }
        steps
    }
}

/// The terminal as it was last drawn.
#[derive(Default)]
struct Drawn {
    /// Columns and rows.
    size: (u16, u16),
    background: Rgb,
    cursor: Option<kea_term::Cursor>,
    rows: Vec<Row>,
    /// The first of them are from before the screen.
    up: usize,
    seen: Seen,
    glide: Glide<Row>,
    /// [`Shows::rest`]. The mouse is on what one sees.
    rest: f32,
    /// The images, from the first cell of the grid: [`image::Drawn::places`].
    images: Vec<(Name, [f32; 4])>,
}

#[derive(Clone)]
struct Row {
    cells: Vec<Cell>,
    /// The parts of images in it.
    pieces: Vec<Piece>,
    /// Rune does not shape a row again while it is the same one. With the cursor and what is selected in it.
    drawn: Option<(Marks, Rc<GridRow>)>,
}

type Marks = (Option<Cursor>, Option<Selected>);

/// A button on the pane, in points from its corner.
#[derive(Debug, Clone, Copy)]
pub struct Mouse {
    pub phase: Phase,
    pub button: PointerButton,
    /// The keys that are held now.
    pub mods: Mods,
    pub at: (f32, f32),
    /// Where the button went down.
    pub from: (f32, f32),
    pub clicks: u32,
    /// Shift was held then.
    pub has_shift: bool,
}

impl Mouse {
    pub fn new(drag: &Drag, button: PointerButton, mods: Mods) -> Mouse {
        Mouse {
            phase: drag.phase,
            button,
            mods,
            at: (drag.x, drag.y),
            from: (drag.x - drag.dx, drag.y - drag.dy),
            clicks: drag.clicks,
            has_shift: drag.press_mods.shift,
        }
    }
}

/// How the pane is shown at this moment.
pub struct Shows<'a> {
    /// The one that a click in its text is for. `None`: it is only a picture, or it floats.
    pub pane: Option<On<PaneId>>,
    pub theme: &'a Theme,
    pub cell: (f32, f32),
    /// Its keys go to the program, and the window has the focus of the system. Not while its connection is lost.
    pub has_keys: bool,
    /// A cursor that blinks is on.
    pub is_lit: bool,
    /// Text that an input method has not finished, when it goes here.
    pub composed: &'a str,
    /// The system wants little motion.
    pub is_calm: bool,
    /// What is free above the first row, besides [`ROOM`].
    pub rest: f32,
}

/// The pane hides or closes. A program that still runs must not think that the button is down for ever.
impl Drop for Terminal {
    fn drop(&mut self) {
        if let Button::Program(button) = self.button {
            let (col, row) = self.pointed;
            self.tell_mouse(
                vec![MouseAction::Release(button)],
                (col + 0.5, row + 0.5),
                Mods::default(),
            );
        }
    }
}

impl Terminal {
    pub fn new(pane: Pane) -> Terminal {
        Terminal {
            said: RefCell::default(),
            pane,
            size: None,
            folder: String::new(),
            wheel: Wheel {
                to: None,
                at: 0.0,
                rest: [0.0; 2],
            },
            button: Button::Kea,
            pointed: (0.0, 0.0),
            cell: (1.0, 1.0),
            drawn: RefCell::default(),
            bar: ScrollBar::default(),
            links: Hand::default(),
        }
    }

    /// Takes what is new.
    pub fn take(&mut self) -> Option<(Contact, Option<String>)> {
        let mut shown = self.pane.shown();
        if self.drawn.get_mut().glide.rests() {
            self.pane.fill(&shown);
        }
        if !std::mem::take(&mut shown.is_new) {
            return None;
        }
        let new = (shown.contact.clone(), shown.trouble.take());
        self.folder = shown.screen.folder().unwrap_or_default();
        let drawn = self.drawn.get_mut();
        let size = drawn.size;
        if drawn.glide.rests() {
            shown.drop_unseen();
        }
        let copied = copy(&mut shown, drawn);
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
    pub fn renew(&mut self, theme: &Theme) {
        if let Err(e) = self.pane.shown().recolour(theme.terminal()) {
            self.pane.tell(Tell::Failed(e.to_string()));
        }
        let drawn = self.drawn.get_mut();
        drawn.glide.land();
        for row in &mut drawn.rows {
            row.drawn = None;
        }
    }

    /// A program writes this, as if the pane had a connection.
    pub fn writes(&self, output: &str) {
        let mut shown = self.pane.shown();
        shown.contact = Contact::Showing;
        shown.read(output.as_bytes()).unwrap();
        image::look(&shown.screen).unwrap();
        shown.is_new = true;
    }

    /// Its cells have 10 by 20 pixels. Without them, no image has a size.
    #[cfg(test)]
    pub fn has_cells(&self) {
        let size = Size {
            cols: 80.try_into().unwrap(),
            rows: 24.try_into().unwrap(),
            cell_width: 10,
            cell_height: 20,
        };
        self.pane.shown().resize(size).unwrap();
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

    /// What went wrong, inside a pane of this size.
    pub fn notes(&self, id: On<PaneId>, who: &str, size: (f32, f32), shows: &Shows) -> Option<El> {
        let (w, h) = shows.cell;
        let cursor = self.drawn.borrow().cursor.map(|at| Rect {
            x: ROOM[3] + f32::from(at.col) * w,
            y: TITLE + ROOM[0] + shows.rest + f32::from(at.row) * h,
            w,
            h,
        });
        self.said
            .borrow_mut()
            .view(Some(id), who, size, cursor, shows.theme)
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

    /// Ctrl+U this many times, in one write. An agent deletes one row of its prompt with one, and the break
    /// before that row with the next. A shell needs one for its line.
    pub fn empty(&mut self, times: usize, is_showing: bool) {
        let ctrl_u: kea_term::Key = "ctrl+u".parse().expect("the name of a key");
        let keys = vec![ctrl_u; times];
        self.input(Box::new(move |screen| screen.press(&keys)), is_showing);
    }

    fn input(&mut self, input: Encode, is_showing: bool) {
        let mut shown = self.pane.shown();
        // One types at the end, so it has to show.
        shown.is_new |= shown.scroll_to_end().is_ok();
        shown.unselect();
        self.drawn.get_mut().glide.land();
        shown.trouble = None;
        shown.is_new |= self.said.get_mut().typed();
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

    /// Where what is selected ends on the screen, from the corner of the pane.
    pub fn selection_end(&self, (w, h): (f32, f32)) -> Option<(f32, f32)> {
        let (left, top) = self.corner();
        let drawn = self.drawn.borrow();
        let (_, end) = drawn.seen.selected?;
        let row = (end.row - drawn.seen.top) as f32 + drawn.glide.behind() as f32;
        Some((left + f32::from(end.col) * w, top + row * h))
    }

    /// What is selected.
    pub fn selected(&self) -> Option<String> {
        self.pane.shown().selected().ok().flatten()
    }

    /// For the large view over the window: the images that it does not have.
    pub fn ask_large(&self, names: Vec<Name>) {
        self.pane.ask_large(names);
    }

    /// Looks which of these is the larger one of an image here.
    pub fn find_larger(&self, small: Name, among: Vec<Name>) {
        self.pane.find_larger(small, among);
    }

    /// Nobody wants to know it any more.
    pub fn stop_finding(&self) {
        self.pane.stop_finding();
    }

    /// Which one it is. `None`: nobody knows it yet.
    pub fn found_larger(&self) -> Option<Option<Name>> {
        self.pane.found_larger()
    }

    /// Takes what the program copied since the last time.
    pub fn copied(&self) -> Copied {
        self.pane.shown().screen.copied()
    }

    /// The mouse is for the program, which asked for it. Not with Shift, and not while one reads earlier rows, which
    /// the program does not know.
    pub fn gives_mouse(&self, has_shift: bool) -> bool {
        let shown = self.pane.shown();
        !has_shift
            && shown.contact == Contact::Showing
            && shown.screen.wheel_to() == Ok(WheelTo::Mouse)
            && shown.is_at_end()
    }

    /// Where the first cell is, in points from the corner of the pane.
    fn corner(&self) -> (f32, f32) {
        (ROOM[3], ROOM[0] + self.drawn.borrow().rest)
    }

    /// Tells the program what the mouse did here, in points from the corner of the pane.
    fn report(&mut self, actions: Vec<MouseAction>, (x, y): (f32, f32), held: Mods) {
        let (left, top) = self.corner();
        let (w, h) = self.cell;
        let at = (
            (x - left) / w,
            (y - top) / h - self.drawn.get_mut().up as f32,
        );
        // Outside, it is the cell at the edge.
        let (cols, rows) = self.drawn.get_mut().size;
        let cell = |at: f32, count: u16| at.floor().clamp(0.0, f32::from(count.max(1) - 1));
        let cell = (cell(at.0, cols), cell(at.1, rows));
        let is_there = std::mem::replace(&mut self.pointed, cell) == cell;
        if is_there && matches!(actions[..], [MouseAction::Move(_)]) {
            return;
        }
        self.tell_mouse(actions, at, held);
    }

    /// `at`: in cells. Without a connection, nobody hears it. Only a release waits for the next one.
    fn tell_mouse(&mut self, actions: Vec<MouseAction>, at: (f32, f32), held: Mods) {
        let waits = matches!(actions[..], [MouseAction::Release(_)]);
        if !waits && self.pane.shown().contact != Contact::Showing {
            return;
        }
        let event = |action| MouseEvent {
            action,
            at,
            shift: held.shift,
            ctrl: held.ctrl,
            alt: held.alt,
        };
        self.pane.mouse(actions.into_iter().map(event).collect());
    }

    /// The mouse moved here without a button.
    pub fn hover(&mut self, at: (f32, f32), held: Mods, cell: (f32, f32)) {
        self.cell = cell;
        self.links.at = Some(at);
        if self.gives_mouse(held.shift) {
            self.report(vec![MouseAction::Move(None)], at, held);
        }
    }

    /// The point is on the screen of the program, or in the room around it. Not where a smaller window on the same
    /// pane leaves the rest of this one empty.
    fn is_on_screen(&mut self, (x, y): (f32, f32)) -> bool {
        let (cols, rows) = self.drawn.get_mut().size;
        let [_, right, bottom, _] = ROOM;
        let (left, top) = self.corner();
        let (w, h) = self.cell;
        x < left + f32::from(cols + 1) * w + right && y < top + f32::from(rows + 1) * h + bottom
    }

    /// A button for the program. False: it is for Kea.
    fn give(&mut self, mouse: &Mouse) -> bool {
        let action = match (mouse.phase, self.button) {
            (Phase::Down, _) => {
                self.button = Button::Kea;
                let Some(button) = button(mouse.button) else {
                    return false;
                };
                if !self.gives_mouse(mouse.has_shift) {
                    return false;
                }
                self.pane.shown().unselect();
                if !self.is_on_screen(mouse.at) {
                    return true;
                }
                self.button = Button::Program(button);
                MouseAction::Press(button)
            }
            (_, Button::Kea | Button::Image(..)) => return false,
            (Phase::Move, Button::Program(button)) => MouseAction::Move(Some(button)),
            (Phase::Up, Button::Program(button)) => {
                self.button = Button::Kea;
                MouseAction::Release(button)
            }
        };
        self.report(vec![action], mouse.at, mouse.mods);
        true
    }

    /// A button. `cell`: the size of one. Also gives what somebody took with it, when it is up.
    pub fn drag(&mut self, mouse: &Mouse, cell: (f32, f32), now: f64) -> (Step, Option<Took>) {
        self.cell = cell;
        if mouse.phase == Phase::Down
            && mouse.button == PointerButton::Primary
            && !mouse.has_shift
            && let Some(name) = self.image_at(mouse.at)
        {
            self.button = Button::Image(name, *mouse);
            return (Step::default(), None);
        }
        if let Button::Image(name, press) = self.button {
            let moved = (mouse.at.0 - press.at.0).hypot(mouse.at.1 - press.at.1);
            match mouse.phase {
                Phase::Move if moved < CLICK => return (Step::default(), None),
                Phase::Up if moved < CLICK => {
                    self.button = Button::Kea;
                    self.pane.shown().unselect();
                    let step = Step {
                        changed: true,
                        ..Step::default()
                    };
                    return (step, Some(Took::Image(name)));
                }
                Phase::Move | Phase::Up => _ = self.drag_text(&press, now),
                Phase::Down => {}
            }
        }
        let (step, text) = self.drag_text(mouse, now);
        (step, text.map(Took::Text))
    }

    /// The image under the mouse, as it was drawn last.
    fn image_at(&self, (x, y): (f32, f32)) -> Option<Name> {
        let ((left, top), (w, h)) = (self.corner(), self.cell);
        let drawn = self.drawn.borrow();
        let (x, y) = ((x - left) / w, (y - top) / h - drawn.glide.behind() as f32);
        let mut images = drawn.images.iter().rev();
        images
            .find(|(_, [left, top, wide, high])| {
                (*left..left + wide).contains(&x) && (*top..top + high).contains(&y)
            })
            .map(|(name, _)| *name)
    }

    /// The link under the mouse, while its key is held.
    pub fn link(&self) -> Option<links::Shown> {
        let (base, at) = self.links.looks()?;
        if self.image_at(at).is_some() {
            return None;
        }
        let ((left, top), (w, h)) = (self.corner(), self.cell);
        let (cols, rows) = (self.drawn.borrow().size.0, self.drawn.borrow().rows.len());
        let (x, y) = (at.0 - left, at.1 - top);
        if x < 0.0 || y < 0.0 || x >= f32::from(cols) * w || y >= rows as f32 * h {
            return None;
        }
        let (row, col) = self.under((x, y));
        let (row, col) = (row, col as u16);
        let shown = self.pane.shown();
        let text = shown.text();
        let line = text.line(row).ok()?;
        let nth = (line.iter()).rposition(|letter| letter.row == row && letter.col <= col)?;
        let link_at = |letter: &Letter| {
            let place = Place {
                row: letter.row,
                col: letter.col,
            };
            text.link(place).ok().flatten()
        };
        let Some(own) = link_at(&line[nth]) else {
            return links::Shown::find(&line, nth, base);
        };
        let is_own = |letter: &&Letter| link_at(letter).as_ref() == Some(&own);
        let first = nth - line[..nth].iter().rev().take_while(is_own).count();
        let last = nth + line[nth..].iter().take_while(is_own).count();
        Some(links::Shown::new(&line[first..last], own))
    }

    /// A button for the program, or for what somebody selects.
    fn drag_text(&mut self, mouse: &Mouse, now: f64) -> (Step, Option<String>) {
        if self.give(mouse) {
            let changed = mouse.phase == Phase::Down;
            return (
                Step {
                    changed,
                    ..Step::default()
                },
                None,
            );
        }
        if mouse.button != PointerButton::Primary {
            return (Step::default(), None);
        }
        let (left, top) = self.corner();
        let [at, from] = [mouse.at, mouse.from].map(|(x, y)| (x - left, y - top));
        let did = match mouse.phase {
            Phase::Down => self.press(mouse, at).map(|()| None),
            Phase::Move => {
                let held = self.pane.shown().held();
                let is_click = (at.0 - from.0).hypot(at.1 - from.1) < CLICK;
                let to = match held {
                    None => return (Step::default(), None),
                    Some((_, Unit::Cell)) if is_click => from,
                    Some(_) => at,
                };
                match self.follow(to) {
                    Ok(false) => return (self.look(now), None),
                    changed => changed.map(|_| None),
                }
            }
            Phase::Up => {
                self.drawn.get_mut().glide.let_go(now);
                self.pane.shown().release()
            }
        };
        let copied = did.and_then(|text| {
            copy(&mut self.pane.shown(), self.drawn.get_mut())?;
            Ok(text)
        });
        let text = copied.unwrap_or_else(|e| {
            self.pane.tell(Tell::Failed(e.to_string()));
            None
        });
        let mut step = self.look(now);
        step.changed = true;
        (step, text)
    }

    fn press(&mut self, mouse: &Mouse, at: (f32, f32)) -> Result<(), kea_term::Error> {
        let place = self.under(at);
        let mut shown = self.pane.shown();
        // With a program that has the mouse, Shift only says that this is for Kea.
        let extends = mouse.has_shift && shown.screen.wheel_to() != Ok(WheelTo::Mouse);
        shown.press(place, Unit::of(mouse.clicks), extends, at)
    }

    /// The row of the text under the mouse, and how many cells it is from the left. Over the edge, it is the row at
    /// the edge.
    fn under(&self, (x, y): (f32, f32)) -> (i64, f32) {
        let (w, h) = self.cell;
        let drawn = self.drawn.borrow();
        let end = drawn.rows.len() as f64 - 0.01;
        let y = f64::from(y / h).clamp(0.0, end.max(0.0));
        let row = (y - drawn.glide.behind()).floor() as i64;
        (drawn.seen.top + row, x / w)
    }

    /// The selection goes with the mouse. False: it is the same.
    fn follow(&mut self, mouse: (f32, f32)) -> Result<bool, kea_term::Error> {
        let place = self.under(mouse);
        self.pane.shown().drag(place, mouse)
    }

    /// While the mouse holds a selection over the edge, the text goes on under it. False: it does not.
    fn pull(&mut self, now: f64) -> bool {
        let Some(((_, y), _)) = self.pane.shown().held() else {
            return false;
        };
        let (_, height) = self.cell;
        let drawn = self.drawn.get_mut();
        let end = drawn.rows.len() as f32 * height;
        let over = f64::from((y.min(0.0) + (y - end).max(0.0)) / height);
        if over == 0.0 {
            drawn.glide.let_go(now);
            return false;
        }
        let speed = (PULL * (over.abs() + over * over)).min(MOST_PULL);
        drawn.glide.pull(speed * over.signum(), height, now)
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
        let Ok(mut to) = self.pane.shown().screen.wheel_to() else {
            return Step::default();
        };
        let mut event = *event;
        if to == WheelTo::Mouse && !self.gives_mouse(event.mods.shift) {
            to = WheelTo::Rows;
            // With Shift, the system turns the wheel to the side.
            if event.mods.shift && event.dy == 0.0 {
                event.dy = event.unrouted_dy.unwrap_or(event.dx);
                event.ticks = event.ticks.filter(|ticks| *ticks != 0.0).or(event.ticks_x);
            }
        }
        if !self.wheel.turns(&event, to, now) {
            return Step::default();
        }
        let ticks = |ticks: Option<f32>| ticks.filter(|_| !event.precise);
        match to {
            WheelTo::Rows => {
                let glide = &mut self.drawn.get_mut().glide;
                glide.moved(&event, height, is_calm, now);
                return self.glide_on(now);
            }
            WheelTo::Arrows => {
                let up = ticks(event.ticks).map_or(event.dy / height, |ticks| ticks * NOTCH);
                let [_, rows] = self.wheel.steps([0.0, up]);
                let name = if rows > 0.0 { "up" } else { "down" };
                let count = (rows.abs() as usize).min(MOST_STEPS);
                if count > 0
                    && let Ok(key) = name.parse::<kea_term::Key>()
                {
                    self.input(
                        Box::new(move |screen| screen.press(&vec![key; count])),
                        is_showing,
                    );
                }
            }
            // A notch is one step, and so is the height of a row on a trackpad, both ways.
            WheelTo::Mouse => {
                let side = ticks(event.ticks_x).unwrap_or(event.dx / height);
                let up = ticks(event.ticks).unwrap_or(event.dy / height);
                let [side, up] = self.wheel.steps([side, up]);
                let mut steps = Vec::new();
                for (count, before, after) in [
                    (side, MouseButton::WheelLeft, MouseButton::WheelRight),
                    (up, MouseButton::WheelUp, MouseButton::WheelDown),
                ] {
                    let button = if count > 0.0 { before } else { after };
                    let count = (count.abs() as usize).min(MOST_STEPS);
                    steps.extend(vec![MouseAction::Press(button); count]);
                }
                if !steps.is_empty() {
                    self.report(steps, (event.x, event.y), event.mods);
                }
            }
        }
        Step::default()
    }

    /// Moves the text on, for this frame.
    pub fn look(&mut self, now: f64) -> Step {
        let is_pulled = self.pull(now);
        let is_moving = !self.drawn.get_mut().glide.rests();
        let mut step = self.glide_on(now);
        if is_pulled {
            step.next = Some(now);
        }
        let held = self.pane.shown().held();
        // Other text can be under the mouse now. When only the program moved it, the person selected nothing more.
        if is_moving
            && let Some((mouse, _)) = held
            && let Ok(true) = self.follow(mouse)
        {
            step.changed |= copy(&mut self.pane.shown(), self.drawn.get_mut()).is_ok();
        }
        step
    }

    fn glide_on(&mut self, now: f64) -> Step {
        if self.drawn.get_mut().glide.rests() {
            return Step::default();
        }
        let before = self.scroll(now);
        let mut step = self.drawn.get_mut().glide.step(now);
        // At the end of a gesture, the nearest row can be the one before.
        let after = self.scroll(now);
        step.changed |= before || after;
        self.bar.shift(-self.drawn.get_mut().glide.behind());
        if self.drawn.get_mut().glide.rests() {
            self.pane.fill(&self.pane.shown());
        }
        step
    }

    /// Shows the rows that the text needs next, as far as they are here. False: nothing moved.
    fn scroll(&mut self, now: f64) -> bool {
        let drawn = self.drawn.get_mut();
        let rows = drawn.glide.asks(now, usize::from(drawn.size.1));
        if rows == 0 {
            return false;
        }
        let mut shown = self.pane.shown();
        // The rows that go out as they are now, with what the program wrote since the last frame.
        let fresh = copy(&mut shown, drawn);
        let moved = shown.scroll(rows);
        let (Ok(()), Ok(lines), Ok([to, visible, all])) = (fresh, moved, shown.place()) else {
            drawn.glide.ended(now);
            return false;
        };
        if rows < 0 {
            self.pane.ask_ahead(&mut shown);
        }
        let waits = rows < 0 && shown.earlier.waits();
        let is_counting = shown.earlier.is_counting();
        let count = lines.unsigned_abs() as usize;
        let all_rows = drawn.rows.len();
        let out = match lines > 0 {
            true => 0..count.min(all_rows),
            false => all_rows - count.min(all_rows)..all_rows,
        };
        let out = drawn.rows[out].to_vec();
        let copied = copy(&mut shown, drawn);
        drop(shown);
        if let Err(e) = copied {
            self.pane.tell(Tell::Failed(e.to_string()));
        }
        if lines != 0 {
            drawn.glide.scrolled(lines, out, true, now);
        }
        // Before the count is here, the bar would have another size than right after it.
        if lines != 0 && !is_counting {
            let part = Part {
                before: to,
                shown: visible,
                all,
            };
            let height = drawn.glide.height() * all_rows as f32;
            self.bar.moved(part, height, -drawn.glide.behind());
        }
        match lines == rows {
            true => {}
            false if waits => drawn.glide.waits(),
            false => drawn.glide.ended(now),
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
        let link = self.link();
        let mut drawn = self.drawn.borrow_mut();
        let drawn = &mut *drawn;
        drawn.rest = shows.rest;
        let look = Look {
            font: theme.mono,
            cell: shows.cell,
            behind: drawn.background,
            block: theme.block,
            on_named: (theme.is_light()).then_some((theme.colours.terminal, theme.surface)),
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
        let Seen {
            top: line,
            selected,
        } = drawn.seen;
        let line = line - above.len() as i64;
        let pieces = above.iter().chain(&drawn.rows).chain(below.iter());
        let left = ROOM[3];
        let images = image::draw(pieces.map(|row| &row.pieces[..]), look.cell);
        self.pane.ask_images(images.missing);
        // For the mouse, from the grid and not from the rows above it.
        let places = images.places.into_iter();
        let places = places.map(|(name, [x, y, w, h])| (name, [x, y - f32::from(from), w, h]));
        drawn.images = places.collect();
        let pressable = drawn.images.iter().map(|(_, [x, y, wide, high])| {
            let zone = el().size(wide * w, high * h).cursor(Pointer::Pointer);
            zone.absolute(left + x * w, (y + first as f32) * h)
        });
        let mut pressable: Vec<_> = pressable.collect();
        if let Some(link) = link {
            let top = first as f32 * h - (line as f32) * h;
            pressable.extend(link.view(look.cell, (left, top), theme));
        }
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
            let selected = selected.and_then(|ends| columns(ends, line + i64::from(y), cols));
            let selected = selected.map(|cols| Selected {
                cols,
                behind: theme.selection,
                ink: theme.ink,
            });
            match &row.drawn {
                Some((before, drawn)) if *before == (cursor, selected) => drawn.clone(),
                _ => {
                    let drawn = draw::row(&row.cells, cursor, selected, &look, Shape::new());
                    let drawn = Rc::new(drawn);
                    row.drawn = Some(((cursor, selected), drawn.clone()));
                    drawn
                }
            }
        });
        let mut cells = grid(cols, w, h, rows.collect()).color(rgb(theme.ink));
        let top = ROOM[0] + shows.rest;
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
                        .children(layer(images.below, left, y))
                        .child(cells.absolute(left, y))
                        .children(layer(images.above, left, y))
                        .children(pressable),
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

/// Images over the rows or under them. `None`: there are none.
fn layer(images: Vec<El>, x: f32, y: f32) -> Option<El> {
    let layer = (!images.is_empty()).then(|| el().w_full().h_full().inert().children(images))?;
    Some(layer.absolute(x, y))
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

fn button(button: PointerButton) -> Option<MouseButton> {
    Some(match button {
        PointerButton::Primary => MouseButton::Left,
        PointerButton::Middle => MouseButton::Middle,
        PointerButton::Secondary => MouseButton::Right,
        PointerButton::Back => MouseButton::Back,
        PointerButton::Forward => MouseButton::Forward,
        _ => return None,
    })
}

/// The columns of this row between two places.
fn columns((from, to): (Place, Place), row: i64, cols: u16) -> Option<(u16, u16)> {
    let start = Place { row, col: 0 }.max(from);
    let end = Place { row, col: cols }.min(to);
    (start < end && start.row == row && end.row == row).then_some((start.col, end.col))
}

fn copy(shown: &mut Shown, to: &mut Drawn) -> Result<(), kea_term::Error> {
    let up = shown.earlier.up;
    let was_up = std::mem::replace(&mut to.up, up);
    let (view, seen) = shown.picture()?;
    to.seen = seen;
    (to.size, to.background, to.cursor) = (view.size()?, view.background(), view.cursor()?);
    let count = usize::from(to.size.1);
    // The earlier rows push those of the screen down.
    to.cursor = (to.cursor.take()).filter(|cursor| usize::from(cursor.row) + up < count);
    if let Some(cursor) = &mut to.cursor {
        cursor.row += up as u16;
    }
    let rows = &mut to.rows;
    rows.resize_with(usize::from(to.size.1), || Row {
        cells: Vec::new(),
        pieces: Vec::new(),
        drawn: None,
    });
    let mut set = |y: usize, cells: &[Cell]| {
        if let Some(row) = rows.get_mut(y) {
            row.cells.clear();
            row.cells.extend_from_slice(cells);
            row.drawn = None;
        }
    };
    if (up, was_up) == (0, 0) {
        view.changed(|y, cells| set(y.into(), cells))?;
    } else {
        view.all(|y, cells| set(usize::from(y) + up, cells))?;
    }
    // Those of a row can change when its text does not.
    rows.iter_mut().for_each(|row| row.pieces.clear());
    for (y, piece) in view.pieces() {
        if let Some(row) = rows.get_mut(usize::from(*y) + up) {
            row.pieces.push(*piece);
        }
    }
    if up == 0 {
        return Ok(());
    }
    shown.earlier.read(up.min(count), |y, cells, pieces| {
        if let Some(row) = rows.get_mut(y) {
            row.cells.clear();
            row.cells.extend_from_slice(cells);
            row.pieces.extend_from_slice(pieces);
            row.drawn = None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::earlier::{More, Part};
    use rune::GesturePhase;

    #[test]
    fn a_row_that_changed_is_drawn_again() {
        let (pane, _reader) = Pane::new(Theme::default().terminal()).unwrap();
        let mut drawn = Drawn::default();
        let show = |output: &str, drawn: &mut Drawn| {
            pane.shown().screen.write(output.as_bytes());
            copy(&mut pane.shown(), drawn).unwrap();
        };
        // The cursor stays on the second row, so only the text can change the first.
        show("a\r\n", &mut drawn);
        for row in &mut drawn.rows {
            let old = GridRow::new(String::new(), Vec::new(), Theme::default().mono);
            row.drawn = Some(((None, None), Rc::new(old)));
        }
        show("", &mut drawn);
        assert!(drawn.rows.iter().all(|row| row.drawn.is_some()));
        show("\x1b7\x1b[Hb\x1b8", &mut drawn);
        assert_eq!(drawn.rows[0].cells[0].text, "b");
        assert!(drawn.rows[0].drawn.is_none());
    }

    const HEIGHT: f32 = 20.0;
    /// From one frame to the next, in seconds.
    const FRAME: f64 = 1.0 / 120.0;

    /// A pane whose program wrote numbered lines, the last 24 of them before the window opened it, and a server that
    /// has the ones before.
    struct Back {
        terminal: Terminal,
        reader: crate::pane::Reader,
        now: f64,
        /// The number of the first line on the screen.
        first: usize,
        /// How many frames an answer takes.
        late: usize,
        asked: usize,
    }

    impl Back {
        fn new(first: usize, late: usize) -> Back {
            let (pane, reader) = Pane::new(Theme::default().terminal()).unwrap();
            {
                let mut shown = pane.shown();
                let rows: Vec<_> = (first..first + 24).map(|n| n.to_string()).collect();
                shown.screen.write(rows.join("\r\n").as_bytes());
                shown.contact = Contact::Showing;
            }
            let mut terminal = Terminal::new(pane);
            terminal.take();
            Back {
                terminal,
                reader,
                now: 1.0,
                first,
                late,
                asked: 0,
            }
        }

        fn writes(&self, output: &str) {
            self.terminal.writes(output);
        }

        fn finger(&mut self, down: f32, phase: GesturePhase) {
            let mut event = WheelEvent::default();
            (event.dy, event.precise) = (down, true);
            (event.phase, event.time) = (phase, Some(self.now));
            (event.x, event.y) = (ROOM[3], ROOM[0]);
            self.terminal.wheel(&event, HEIGHT, false, true, self.now);
        }

        /// The server answers, when it had its time.
        fn answer(&mut self) {
            let mut shown = self.terminal.pane.shown();
            let More::Asked(_) = shown.earlier.more else {
                self.asked = 0;
                return;
            };
            self.asked += 1;
            if self.asked < self.late {
                return;
            }
            let end = self.first - shown.earlier.rows();
            let begin = end.saturating_sub(100);
            let rows: Vec<_> = (begin..end).map(|n| n.to_string()).collect();
            let came = kea_client::Earlier {
                cols: 80.try_into().unwrap(),
                rows: rows.len() as u64,
                output: rows.join("\r\n"),
                more: begin as u64,
                goes_on: false,
            };
            let part = Part::new(&came, &Theme::default().terminal(), (0, 0)).unwrap();
            shown.came(part, came.more, 80).unwrap();
        }

        /// Draws the next frame. Gives the line at the upper edge, with the part of it that is out of view, and whether
        /// one more frame is due.
        fn frame(&mut self) -> (f64, bool) {
            self.now += FRAME;
            self.answer();
            self.terminal.take();
            let step = self.terminal.look(self.now);
            let drawn = self.terminal.drawn.get_mut();
            let numbers: Vec<usize> = (drawn.rows.iter())
                .map(|row| row.cells.iter().map(|cell| cell.text.as_str()))
                .map(|text| text.collect::<String>().trim().parse().unwrap())
                .collect();
            let is_next = |pair: &[usize]| pair[0] + 1 == pair[1];
            assert!(numbers.windows(2).all(is_next), "{numbers:?}");
            (
                numbers[0] as f64 - drawn.glide.behind(),
                step.next.is_some(),
            )
        }
    }

    #[test]
    fn the_text_waits_for_earlier_rows_and_never_jumps() {
        // At once, and after 160 ms.
        for late in [1, 20] {
            let mut back = Back::new(1000, late);
            back.finger(0.0, GesturePhase::Began);
            let (mut places, mut waited) = (Vec::new(), 0);
            // A flick back over 300 rows in 2.5 seconds, and then the hand rests.
            for frame in 0..700 {
                if frame < 300 {
                    back.finger(HEIGHT, GesturePhase::Moved);
                }
                let (place, _) = back.frame();
                let before = places.last().copied().unwrap_or(1000.0);
                assert!(place <= before + 1e-6, "back from {before} to {place}");
                // It catches up a little faster than the hand, and not at once.
                assert!(before - place < 1.6, "a jump from {before} to {place}");
                waited += usize::from(place == before && frame < 300);
                places.push(place);
            }
            assert_eq!(places.last(), Some(&700.0), "nothing is lost");
            // Only for the first part, and the frames that the text is behind the hand.
            assert!(waited <= late + 5, "{waited} frames");
            assert!(!back.frame().1, "no frames at rest");
        }
    }

    #[test]
    fn the_scroll_bar_goes_with_the_text_alone_when_parts_come() {
        // The window has no row above the screen, or more than those at which it asks for the next part.
        for (own, late) in [(0, 1), (0, 20), (600, 1), (600, 20)] {
            let mut back = Back::new(1000, late);
            for n in 0..own {
                back.writes(&format!("\r\n{}", 1024 + n));
            }
            back.terminal.take();
            back.finger(0.0, GesturePhase::Began);
            let mut seen = 0;
            for _ in 0..1000 {
                back.finger(HEIGHT * 2.0, GesturePhase::Moved);
                let (line, _) = back.frame();
                let behind = back.terminal.drawn.get_mut().glide.behind();
                let (top, size) = back.terminal.bar.place(-behind);
                if size == 0.0 {
                    continue;
                }
                seen += 1;
                let want = (480.0 - 28.0) * line / (1000 + own) as f64;
                assert_eq!(size, 28.0);
                assert!((f64::from(top) - want).abs() < 0.01, "{top}, not {want}");
            }
            assert!(seen > 900, "{seen} frames with a bar");
            assert_eq!(back.frame().0, 0.0);
        }
    }

    #[test]
    fn the_first_line_is_the_end_and_a_dead_server_ends_the_wait() {
        let mut back = Back::new(150, 3);
        back.finger(0.0, GesturePhase::Began);
        for _ in 0..200 {
            back.finger(HEIGHT * 2.0, GesturePhase::Moved);
            back.frame();
        }
        assert_eq!(back.frame().0, 0.0);
        let [above, _, all] = back.terminal.pane.shown().place().unwrap();
        assert_eq!((above, all), (0, 174));
        assert!(!back.frame().1);

        let mut back = Back::new(150, usize::MAX);
        back.finger(0.0, GesturePhase::Began);
        back.finger(HEIGHT * 9.0, GesturePhase::Moved);
        assert!(back.frame().1);
        std::thread::sleep(std::time::Duration::from_secs_f64(crate::glide::LATE));
        back.frame();
        assert_eq!(back.frame(), (150.0, false));
    }

    #[test]
    fn output_moves_no_row_under_a_reader_and_ends_what_nobody_sees() {
        let mut back = Back::new(500, 1);
        let scroll = |back: &mut Back, rows: f32| {
            back.finger(0.0, GesturePhase::Began);
            back.finger(HEIGHT * rows, GesturePhase::Moved);
            for _ in 0..20 {
                back.frame();
            }
            back.finger(0.0, GesturePhase::Ended);
            for _ in 0..60 {
                back.frame();
            }
            back.frame().0
        };
        // Some rows of the screen still show.
        assert_eq!(scroll(&mut back, 10.0), 490.0);
        for n in 524..560 {
            back.writes(&format!("\r\n{n}"));
            assert_eq!(back.frame().0, 490.0);
        }
        assert_eq!(scroll(&mut back, -100.0), 536.0);
        // Now the next output can clear them, so they are asked for again.
        assert!(back.terminal.pane.shown().earlier.rows() > 0);
        back.writes("\x1b[0m");
        back.frame();
        assert_eq!(back.terminal.pane.shown().earlier.rows(), 0);
        assert_eq!(scroll(&mut back, 60.0), 476.0);
    }

    #[test]
    fn no_line_is_missing_when_the_screen_drops_its_oldest_rows() {
        let mut back = Back::new(500, 1);
        back.finger(0.0, GesturePhase::Began);
        back.finger(HEIGHT * 10.0, GesturePhase::Moved);
        for _ in 0..80 {
            back.frame();
        }
        back.finger(0.0, GesturePhase::Ended);
        for _ in 0..60 {
            back.frame();
        }
        assert_eq!(back.frame().0, 490.0);
        // More than a terminal keeps. Each frame looks if the lines follow each other.
        for n in 0..12 {
            let first = 524 + n * 1000;
            let lines: String = (first..first + 1000).map(|n| format!("\r\n{n}")).collect();
            back.writes(&lines);
            back.frame();
        }
        assert_eq!(back.terminal.pane.shown().earlier.rows(), 0);
    }

    #[test]
    fn a_full_screen_program_is_not_asked_for_earlier_rows() {
        let back = Back::new(500, 1);
        back.writes("\x1b[?1049h");
        let pane = &back.terminal.pane;
        pane.ask_ahead(&mut pane.shown());
        assert_eq!(pane.shown().earlier.more, More::Open);
        back.writes("\x1b[?1049l");
        pane.ask_ahead(&mut pane.shown());
        assert_ne!(pane.shown().earlier.more, More::Open);
    }

    #[test]
    fn a_program_that_holds_its_picture_back_does_not_move_the_earlier_rows() {
        let mut back = Back::new(500, 1);
        back.finger(0.0, GesturePhase::Began);
        back.finger(HEIGHT * 10.0, GesturePhase::Moved);
        let mut last = 500.0;
        for frame in 0..60 {
            if frame == 20 {
                assert_eq!(last, 490.0);
                back.writes("\x1b[?2026h\r\n524\r\n525\r\n526\r\n527\r\n528");
            }
            if frame == 22 {
                back.finger(HEIGHT * 3.0, GesturePhase::Moved);
            }
            if frame == 40 {
                back.writes("\x1b[?2026l");
            }
            let (place, _) = back.frame();
            assert!(place <= last, "frame {frame}: back from {last} to {place}");
            last = place;
        }
        assert_eq!(last, 487.0);
    }

    /// The left button, `rows` from the top and `cols` from the left.
    fn button(
        back: &mut Back,
        phase: Phase,
        (row, col): (f32, f32),
        clicks: u32,
        shift: bool,
    ) -> Option<String> {
        let [top, _, _, left] = ROOM;
        let at = (left + col * 10.0, top + row * HEIGHT);
        // Far from the press: no click.
        let from = if phase == Phase::Down {
            at
        } else {
            (-100.0, 0.0)
        };
        let mouse = Mouse {
            phase,
            button: PointerButton::Primary,
            mods: Mods::default(),
            at,
            from,
            clicks,
            has_shift: shift,
        };
        match back.terminal.drag(&mouse, (10.0, HEIGHT), back.now).1? {
            Took::Text(text) => Some(text),
            Took::Image(name) => panic!("no image {name:?}"),
        }
    }

    fn drags(
        back: &mut Back,
        from: (f32, f32),
        to: (f32, f32),
        clicks: u32,
        shift: bool,
    ) -> Option<String> {
        button(back, Phase::Down, from, clicks, shift);
        button(back, Phase::Move, to, clicks, shift);
        button(back, Phase::Up, to, clicks, shift)
    }

    fn says(output: &str) -> Back {
        let mut back = Back::new(0, 1);
        back.writes(&format!("\x1b[H\x1b[2J{output}"));
        back.terminal.take();
        back
    }

    #[test]
    fn a_drag_takes_cells_words_or_lines_and_shift_goes_on_from_there() {
        let mut back = says("one two-three four\r\nfive six");
        let two = drags(&mut back, (0.5, 4.2), (0.5, 7.1), 1, false);
        assert_eq!(two.as_deref(), Some("two"));
        // From right to left, and over rows.
        let back_up = drags(&mut back, (1.5, 4.1), (0.5, 13.9), 1, false);
        assert_eq!(back_up.as_deref(), Some("four\nfive"));
        let word = drags(&mut back, (0.5, 6.0), (0.5, 6.0), 2, false);
        assert_eq!(word.as_deref(), Some("two-three"));
        let words = drags(&mut back, (0.5, 6.0), (1.5, 1.0), 2, false);
        assert_eq!(words.as_deref(), Some("two-three four\nfive"));
        // By words, as before.
        let more = drags(&mut back, (1.5, 6.0), (1.5, 6.0), 1, true);
        assert_eq!(more.as_deref(), Some("two-three four\nfive six"));
        let line = drags(&mut back, (1.5, 2.0), (1.5, 2.0), 3, false);
        assert_eq!(line.as_deref(), Some("five six"));
        // A click ends it.
        assert_eq!(drags(&mut back, (0.5, 2.0), (0.5, 2.1), 1, false), None);
        assert_eq!(back.terminal.selected(), None);
    }

    #[test]
    fn a_selection_ends_when_a_program_writes_other_text_there() {
        let mut back = says("one\r\ntwo\r\nthree");
        assert!(drags(&mut back, (0.5, 0.0), (1.5, 9.0), 1, false).is_some());
        let selected = |back: &mut Back, output: &str| {
            back.writes(output);
            back.terminal.take();
            back.terminal.selected()
        };
        let same = Some("one\ntwo".to_owned());
        // Below it, the same text again, and so much that it leaves the screen.
        assert_eq!(selected(&mut back, "\r\nfour"), same);
        assert_eq!(selected(&mut back, "\x1b7\x1b[2;1H\x1b[2Ktwo\x1b8"), same);
        assert_eq!(selected(&mut back, &"\r\nmore".repeat(100)), same);
        assert_eq!(selected(&mut back, "\x1b[3J"), None);

        let mut back = says("one\r\ntwo\r\nthree");
        button(&mut back, Phase::Down, (0.5, 0.0), 1, false);
        button(&mut back, Phase::Move, (1.5, 9.0), 1, false);
        // While the button is down, it is what the person selected.
        assert_eq!(selected(&mut back, "\x1b[2;1Hsix"), same);
        assert_eq!(button(&mut back, Phase::Up, (1.5, 9.0), 1, false), same);
        assert_eq!(back.terminal.selected(), None);
        // A key for the program ends it too.
        assert!(drags(&mut back, (0.5, 0.0), (0.5, 9.0), 1, false).is_some());
        back.terminal.send(Did::Text("a".to_owned()), true);
        assert_eq!(back.terminal.selected(), None);
        // And a full-screen program.
        assert!(drags(&mut back, (0.5, 0.0), (0.5, 9.0), 1, false).is_some());
        assert_eq!(selected(&mut back, "\x1b[?1049h"), None);
    }

    #[test]
    fn a_drag_copies_what_it_took_when_the_program_draws_before_the_button_is_up() {
        // Each time, two rows are selected. Then the program writes, and only then the button goes up.
        for output in [
            // As Claude Code does while it works: it erases the row, or moves all of them.
            "\x1b[1;1H\x1b[K\r\n\x1b[K",
            &"\r\nmore".repeat(3),
            "\x1b[H\x1b[2J\x1b[3J",
            "\x1b[?1049h",
        ] {
            let mut back = says("one two\r\nthree\r\nfour\x1b[24;1H");
            button(&mut back, Phase::Down, (0.5, 4.0), 1, false);
            button(&mut back, Phase::Move, (1.5, 3.0), 1, false);
            back.writes(output);
            back.terminal.take();
            back.terminal.look(back.now);
            let copied = button(&mut back, Phase::Up, (1.5, 3.0), 1, false);
            assert_eq!(copied.as_deref(), Some("two\nthr"), "{output:?}");
        }
        // A new width moves the text to other places.
        let mut back = says("one two");
        button(&mut back, Phase::Down, (0.5, 0.0), 1, false);
        button(&mut back, Phase::Move, (0.5, 3.0), 1, false);
        let size = Size {
            cols: 40.try_into().unwrap(),
            rows: 24.try_into().unwrap(),
            cell_width: 0,
            cell_height: 0,
        };
        back.terminal.pane.shown().resize(size).unwrap();
        back.terminal.take();
        let copied = button(&mut back, Phase::Up, (0.5, 3.0), 1, false);
        assert_eq!(copied.as_deref(), Some("one"));
    }

    #[test]
    fn while_a_program_draws_one_copies_what_shows() {
        // The program holds its picture back, and has erased the text and written another one.
        let half = "\x1b[?2026h\x1b[1;1H\x1b[2Ksix";
        let mut back = says("one\r\ntwo\r\nthree");
        let one = drags(&mut back, (0.5, 0.0), (0.5, 9.0), 1, false);
        assert_eq!(one.as_deref(), Some("one"));
        back.writes(half);
        back.terminal.take();
        assert_eq!(back.terminal.selected(), one);
        // It was the same text again.
        back.writes("\x1b[1;1Hone\x1b[?2026l");
        back.terminal.take();
        assert_eq!(back.terminal.selected(), one);
    }

    #[test]
    fn a_new_width_ends_a_selection_and_a_new_height_does_not() {
        let size = |cols: u16, rows: u16| Size {
            cols: cols.try_into().unwrap(),
            rows: rows.try_into().unwrap(),
            cell_width: 0,
            cell_height: 0,
        };
        let mut back = says("one two\r\nthree");
        let one = drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, false);
        let mut to = |cols, rows| {
            back.terminal.pane.shown().resize(size(cols, rows)).unwrap();
            back.terminal.pane.shown().is_new = true;
            back.terminal.take();
            back.terminal.selected()
        };
        assert_eq!(to(80, 12), one);
        assert_eq!(to(80, 30), one);
        assert_eq!(to(40, 30), None);
    }

    #[test]
    fn shift_selects_when_a_program_has_the_mouse() {
        let mut back = says("one two\x1b[?1000h\x1b[?1006h");
        assert!(back.terminal.gives_mouse(false));
        assert_eq!(drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, false), None);
        let one = drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, true);
        assert_eq!(one.as_deref(), Some("one"));
        // Again: a new one, and not more of the one before.
        let two = drags(&mut back, (0.5, 4.0), (0.5, 7.0), 1, true);
        assert_eq!(two.as_deref(), Some("two"));
    }

    const ASKS: &str = "\x1b[?1003h\x1b[?1006h";

    fn heard(back: &mut Back) -> String {
        back.reader.heard().1.replace('\x1b', "")
    }

    /// The mouse without a button, in a cell.
    fn hovers(back: &mut Back, row: f32, col: f32) {
        let [top, _, _, left] = ROOM;
        let at = (left + col * 10.0, top + row * HEIGHT);
        back.terminal.hover(at, Mods::default(), (10.0, HEIGHT));
    }

    #[test]
    fn a_program_that_asks_gets_the_button_until_it_is_up() {
        let mut back = says(&format!("one two{ASKS}"));
        let one = drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, true);
        assert_eq!((one.as_deref(), &*heard(&mut back)), (Some("one"), ""));
        // Its press ends the selection. The release is far outside.
        button(&mut back, Phase::Down, (1.5, 2.5), 1, false);
        assert_eq!(back.terminal.selected(), None);
        button(&mut back, Phase::Move, (1.6, 2.6), 1, false);
        button(&mut back, Phase::Move, (1.5, 3.5), 1, false);
        assert_eq!(heard(&mut back), "[<0;3;2M[<32;4;2M");
        button(&mut back, Phase::Move, (80.0, -10.0), 1, false);
        assert_eq!(heard(&mut back), "[<32;1;24M");
        // At the edge, it is the same cell.
        button(&mut back, Phase::Move, (85.0, -15.0), 1, false);
        assert_eq!(heard(&mut back), "");
        button(&mut back, Phase::Up, (90.0, -20.0), 1, false);
        assert_eq!(heard(&mut back), "[<0;1;24m");
        // In the room beside the text, it is the nearest cell. Where this terminal ends, there is nobody.
        button(&mut back, Phase::Down, (-0.3, -1.0), 1, false);
        button(&mut back, Phase::Up, (-0.3, -1.0), 1, false);
        assert_eq!(heard(&mut back), "[<0;1;1M[<0;1;1m");
        drags(&mut back, (40.0, 90.0), (3.5, 3.5), 1, false);
        assert_eq!(heard(&mut back), "");
        // It gives the mouse back during a drag: Kea does not begin in the middle of it.
        button(&mut back, Phase::Down, (0.5, 0.0), 1, false);
        heard(&mut back);
        back.writes("\x1b[?1003l");
        button(&mut back, Phase::Move, (0.5, 5.0), 1, false);
        assert_eq!(button(&mut back, Phase::Up, (0.5, 5.0), 1, false), None);
        assert_eq!(heard(&mut back), "");
        assert!(drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, false).is_some());
    }

    #[test]
    fn movement_that_waits_is_only_the_newest_and_stays_in_its_order() {
        let mut back = says(ASKS);
        for col in 1..50 {
            hovers(&mut back, 0.5, col as f32);
        }
        button(&mut back, Phase::Down, (0.5, 50.0), 1, false);
        for col in 51..60 {
            button(&mut back, Phase::Move, (0.5, col as f32), 1, false);
        }
        button(&mut back, Phase::Up, (0.5, 60.0), 1, false);
        hovers(&mut back, 0.5, 61.0);
        let all = "[<35;50;1M[<0;51;1M[<32;60;1M[<0;61;1m[<35;62;1M";
        assert_eq!(heard(&mut back), all);
        hovers(&mut back, 0.5, 62.0);
        assert_eq!(heard(&mut back), "[<35;63;1M");
    }

    fn notch(back: &mut Back, ticks: f32, shift: bool) {
        let mut event = WheelEvent::default();
        (event.x, event.y) = (ROOM[3], ROOM[0]);
        event.ticks = Some(ticks);
        match shift {
            true => (event.dx, event.unrouted_dy) = (ticks * 40.0, Some(ticks * 40.0)),
            false => event.dy = ticks * 40.0,
        }
        event.mods.shift = shift;
        (back.terminal).wheel(&event, HEIGHT, false, true, back.now);
    }

    #[test]
    fn the_wheel_goes_to_the_program_in_whole_steps() {
        let mut back = says(ASKS);
        notch(&mut back, 1.0, false);
        notch(&mut back, -2.0, false);
        assert_eq!(heard(&mut back), "[<64;1;1M[<65;1;1M[<65;1;1M");
        // A quarter of a row each time.
        back.finger(0.0, GesturePhase::Began);
        for _ in 0..12 {
            back.finger(HEIGHT / 4.0, GesturePhase::Moved);
        }
        assert_eq!(heard(&mut back), "[<64;1;1M".repeat(3));
        back.finger(HEIGHT * 1000.0, GesturePhase::Moved);
        assert_eq!(heard(&mut back), "[<64;1;1M".repeat(MOST_STEPS));
    }

    #[test]
    fn the_rest_of_a_flick_is_for_nobody_else() {
        let mut back = says("\x1b[?1049h");
        back.finger(0.0, GesturePhase::Began);
        back.finger(HEIGHT, GesturePhase::Moved);
        assert_eq!(heard(&mut back), "[A");
        // The program ends, and the next one asks for the mouse.
        for next in ["\x1b[?1049l", ASKS] {
            back.writes(next);
            back.finger(HEIGHT, GesturePhase::Moved);
            assert_eq!(heard(&mut back), "");
            assert!(back.terminal.drawn.get_mut().glide.rests());
        }
        back.finger(0.0, GesturePhase::Began);
        back.finger(HEIGHT, GesturePhase::Moved);
        assert_eq!(heard(&mut back), "[<64;1;1M");
    }

    #[test]
    fn with_shift_the_wheel_scrolls_back_and_the_program_waits_until_the_end() {
        let mut back = Back::new(1000, 1);
        back.writes(ASKS);
        notch(&mut back, 1.0, true);
        while back.frame().1 {}
        assert!(back.frame().0 < 1000.0);
        // Kea has the mouse, for text that the program does not know.
        assert!(!back.terminal.gives_mouse(false));
        assert!(drags(&mut back, (0.5, 0.0), (0.5, 3.0), 1, false).is_some());
        notch(&mut back, -1.0, false);
        while back.frame().1 {}
        assert_eq!((back.frame().0, &*heard(&mut back)), (1000.0, ""));
        notch(&mut back, -1.0, false);
        assert_eq!(heard(&mut back), "[<65;1;1M");
    }

    #[test]
    fn a_drag_over_the_edge_goes_on_evenly_into_rows_that_are_not_here_yet() {
        for late in [1, 20] {
            let mut back = Back::new(900, late);
            button(&mut back, Phase::Down, (5.5, 9.0), 1, false);
            // Three rows above the edge.
            button(&mut back, Phase::Move, (-3.0, 0.0), 1, false);
            let mut last = 900.0;
            let mut frames = 0;
            while last > 0.0 && frames < 2000 {
                let (place, goes_on) = back.frame();
                assert!(place <= last + 1e-6, "back from {last} to {place}");
                // 180 rows in a second.
                assert!(last - place < 3.0, "a jump from {last} to {place}");
                assert!(goes_on || place == 0.0, "it stopped at {place}");
                (last, frames) = (place, frames + 1);
            }
            assert!(frames < 700, "{frames} frames");
            back.frame();
            assert!(!back.frame().1, "no frames at the end");
            let text = button(&mut back, Phase::Up, (-3.0, 0.0), 1, false).unwrap();
            let want: Vec<_> = (0..=905).map(|n| n.to_string()).collect();
            assert!(text == want.join("\n"), "{} bytes", text.len());
            // They stay as long as they are selected, also when nobody looks at them.
            back.terminal.pane.shown().scroll_to_end().unwrap();
            back.writes("\x1b[0m");
            back.terminal.take();
            assert_eq!(back.terminal.selected(), Some(text));
        }
    }
    /// A pane whose program wrote 1500 lines, some longer than a row, before the window opened it, and `own` more after
    /// that. The server is a real terminal.
    struct Wraps {
        back: Back,
        server: kea_term::Screen,
        /// As the server has them: of the picture, and of each part.
        marks: Vec<kea_term::Mark>,
        /// An answer that is on its way.
        came: Option<kea_client::Earlier>,
    }

    impl Wraps {
        fn new(own: usize) -> Wraps {
            let mut server = kea_term::Screen::new(80, 24).unwrap();
            let line = |n: usize| format!("{n} {}", "x".repeat([0, 60, 130][n % 3]));
            let lines =
                |lines: std::ops::RangeInclusive<usize>| lines.map(line).collect::<Vec<_>>();
            server.write(lines(1..=1500).join("\r\n").as_bytes());
            let mark = server.mark().unwrap();
            let mut picture = Vec::new();
            let has = kea_term::Has::ScreenOnly;
            assert!(
                server
                    .picture(has, kea_term::Images::Names, usize::MAX, &mut picture)
                    .unwrap()
            );
            let back = Back::new(0, 1);
            back.terminal.pane.shown().screen.write(b"\x1b[H\x1b[2J");
            let (marks, came) = (vec![mark], None);
            let mut wraps = Wraps {
                back,
                server,
                marks,
                came,
            };
            wraps.back.writes(&String::from_utf8(picture).unwrap());
            for line in lines(1501..=1500 + own) {
                wraps.server.write(format!("\r\n{line}").as_bytes());
                wraps.back.writes(&format!("\r\n{line}"));
            }
            wraps.frame();
            wraps
        }

        fn resize(&mut self, cols: u16, rows: u16) {
            self.server.resize(cols, rows, (0, 0)).unwrap();
            let size = Size {
                cols: cols.try_into().unwrap(),
                rows: rows.try_into().unwrap(),
                cell_width: 0,
                cell_height: 0,
            };
            let mut shown = self.back.terminal.pane.shown();
            shown.resize(size).unwrap();
            shown.is_new = true;
        }

        /// The server gets the question, and makes its answer.
        fn ask(&mut self) {
            let shown = self.back.terminal.pane.shown();
            let (More::Asked(_), None) = (shown.earlier.more, &self.came) else {
                return;
            };
            let count = shown.earlier.count();
            let part = self.server.earlier(&self.marks[count], 500, 1 << 16);
            let part = part.unwrap().unwrap();
            self.marks.truncate(count + 1);
            self.marks.push(part.before);
            self.came = Some(kea_client::Earlier {
                cols: part.cols.try_into().unwrap(),
                rows: part.rows as u64,
                output: String::from_utf8(part.output).unwrap(),
                more: part.more as u64,
                goes_on: part.goes_on,
            });
        }

        fn answer(&mut self) {
            self.ask();
            if let Some(came) = self.came.take() {
                let part = Part::new(&came, &Theme::default().terminal(), (0, 0)).unwrap();
                let mut shown = self.back.terminal.pane.shown();
                shown.came(part, came.more, came.cols.get()).unwrap();
            }
        }

        /// The first row that shows.
        fn frame(&mut self) -> String {
            self.back.now += FRAME;
            self.back.terminal.take();
            self.back.terminal.look(self.back.now);
            let row = &self.back.terminal.drawn.get_mut().rows[0];
            let text: String = row.cells.iter().map(|cell| cell.text.as_str()).collect();
            text.trim_end().to_owned()
        }

        /// Scrolls until this line is the first one.
        fn go_to(&mut self, line: usize) {
            self.back.finger(0.0, GesturePhase::Began);
            for _ in 0..20_000 {
                let first = self.frame();
                let number = first.split(' ').next().unwrap().parse::<usize>();
                if number == Ok(line) {
                    self.back.finger(0.0, GesturePhase::Ended);
                    for _ in 0..60 {
                        self.frame();
                    }
                    return;
                }
                let rows = if number.is_ok_and(|n| n > line + 40) {
                    10.0
                } else {
                    1.0
                };
                self.back.finger(HEIGHT * rows, GesturePhase::Moved);
                self.answer();
            }
            panic!("line {line} does not come");
        }

        /// The number of the line that begins in the first row.
        fn line(&mut self) -> usize {
            let first = self.frame();
            first.split(' ').next().unwrap().parse().unwrap()
        }
    }

    #[test]
    fn at_a_new_size_the_line_at_the_top_stays() {
        let sizes: [&[(u16, u16)]; 6] = [
            &[(40, 24)],
            &[(120, 24)],
            &[(100, 50)],
            &[(80, 12)],
            &[(40, 24), (33, 24)],
            &[(40, 24), (80, 24)],
        ];
        // From before the window opened the pane, and from after that.
        for (own, line) in [(0, 1), (0, 700), (0, 1400), (100, 700), (900, 1800)] {
            for sizes in sizes {
                let mut pane = Wraps::new(own);
                pane.go_to(line);
                for (cols, rows) in sizes {
                    pane.resize(*cols, *rows);
                    assert_eq!(pane.line(), line, "{own} own, {sizes:?}");
                }
                if line != 700 || sizes.len() == 1 {
                    continue;
                }
                // The way goes on from there, over each line, and the bar has the place that the server knows.
                pane.back.finger(0.0, GesturePhase::Began);
                let mut last = line;
                while last > 1 {
                    pane.back.finger(HEIGHT, GesturePhase::Moved);
                    let first = pane.frame();
                    pane.answer();
                    if let Some(Ok(n)) = first.split(' ').next().map(str::parse::<usize>)
                        && first.contains(' ') | (n % 3 == 0)
                    {
                        assert!(n == last || n + 1 == last, "{n} after {last}, {sizes:?}");
                        last = n;
                    }
                }
                let [_, _, all] = pane.back.terminal.pane.shown().place().unwrap();
                assert_eq!(all, pane.server.place().unwrap()[2], "{own} own, {sizes:?}");
            }
        }
    }

    #[test]
    fn at_a_new_size_the_end_stays_and_a_part_on_its_way_moves_nothing() {
        let mut pane = Wraps::new(0);
        pane.resize(40, 24);
        pane.frame();
        let [above, shown, all] = pane.back.terminal.pane.shown().place().unwrap();
        assert_eq!(above + shown, all);

        let mut pane = Wraps::new(0);
        pane.go_to(1300);
        // The answer is for the width before.
        pane.back.finger(0.0, GesturePhase::Began);
        while !matches!(pane.back.terminal.pane.shown().earlier.more, More::Asked(_)) {
            pane.back.finger(HEIGHT, GesturePhase::Moved);
            pane.frame();
        }
        pane.back.finger(0.0, GesturePhase::Ended);
        for _ in 0..60 {
            pane.frame();
        }
        let before = pane.frame();
        pane.ask();
        pane.resize(40, 24);
        assert!(before.starts_with(&pane.frame()));
        pane.answer();
        assert!(before.starts_with(&pane.frame()));
        pane.go_to(1);
    }
}
