//! One editor as the window shows it: the grid of its pane, what floats over it, and what goes to Neovim.
//! Kea draws all of it in its own look, and Neovim only says what each part means ([`look`]).
//!
//! The grids, floats, and the mouse are adapted from Kea v1 (`src/cells.rs`, see `NOTICE.md`).

pub mod command;
mod gutter;
pub mod look;
pub mod stream;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use kea_client::look::CurrentLine;
use kea_client::{EditorRoom, MOST_COPIED};
use kea_nvim::command::CommandLine;
use kea_nvim::feed::Mouse;
use kea_nvim::input::Input;
use kea_nvim::screen::{self, Grid, KeysGoTo, Over, Placed, Screen};
use kea_nvim::{Value, field};
use kea_term::{Cell, CursorShape, Width};
use rune::text::advance;
use rune::{
    Drag, El, GridRow, Mods, Phase, PointerButton, Shape, TextStyle, WheelEvent, col, el, grid,
    text,
};
use tokio::sync::oneshot;

use crate::draw::{self, Cursor, Look, rgb};
use crate::glide::{Ends, Glide, NOTCH, Step};
use crate::layout::{self, LINE, ROOM, Rect};
use crate::order::Did;
use crate::pane::Contact;
use crate::scrollbar::{Part as Seen, ScrollBar};
use crate::terminal::{Shows, unfinished};
use crate::theme::{ROUND, ROUND_ROW, Theme};
use crate::window::cell;
use gutter::{Change, Gutter, Line, Part};
use look::{Look as Meaning, ThisLine};
use stream::{Asks, Pane};

/// A piece of a paste, in bytes. One frame has room for twice as much.
const PIECE: usize = 32 << 10;
/// So many bytes, as for Neovim's own `"+p`.
const TOO_LONG: &str = "This text is too long to paste. An editor takes 1 MB.";
/// The columns for one notch of a wheel. Neovim scrolls one for each event (`mousescroll` in `editor.lua`).
const COLUMNS: f32 = 6.0;

/// How long Neovim takes for a row, in seconds, until one was measured.
const ANSWERS: f64 = 0.03;

/// The footer has the keys of a command only when they stay for so long, in seconds.
const STAYS: f64 = 0.12;
/// So many cells of a line fade before its cut.
const FADE: usize = 12;

/// The room around the text of a float that brings no border: at its sides, and above and below.
const PAD: (f32, f32) = (8.0, 4.0);
/// The room beside the words of a fold.
const CHIP: f32 = 7.0;
/// The command line and the messages stand so far from the edges of the pane. With the room in it, its text
/// begins where that of a pane does.
const MARGIN: f32 = 6.0;

pub struct Editor {
    pane: Pane,
    room: Option<EditorRoom>,
    /// The part of a cell that the wheel moved and that did not scroll yet: to the side, and up in a float.
    wheel: [f32; 2],
    /// The cell under the wheel, where Neovim hears it. `None`: it is over another pane of this Neovim, and the text
    /// here can go along, as in a diff.
    under: Option<(u16, u16)>,
    /// The grid and the cell where the button went down, and where the mouse was last.
    held: Option<(u64, (u16, u16))>,
    /// How far down the text was when the button went down, in points.
    shift: f32,
    drawn: RefCell<Drawn>,
    /// What Neovim wants of the window, which takes it.
    pub asks: Vec<Asks>,
    half: Half,
}

/// The keys of a command that is not whole, such as `2d`. Neovim has each key there for a moment.
#[derive(Default)]
struct Half {
    keys: String,
    /// On the clock of the window.
    since: f64,
    /// For [`STAYS`].
    shows: bool,
}

/// The picture as it was last taken.
#[derive(Default)]
struct Drawn {
    looks: HashMap<u64, Meaning>,
    body: Body,
    /// From the lowest to the highest. Only the pane that has the keys of its Neovim draws them, so that
    /// each is there once.
    floats: Vec<Float>,
    messages: Messages,
    /// The command line, while one is open. The window draws it.
    command: Option<CommandLine>,
    foot: Foot,
    cursor: Option<At>,
    /// Where it was last in the text of the pane.
    home: Option<At>,
    keys: Keys,
    mode: Mode,
    /// The line and the column of the cursor, from 1.
    at: Option<(u64, u64)>,
    /// The last row where the line with the cursor can be.
    lowest: Option<usize>,
    /// Of the text of the pane.
    glide: Glide<Row>,
    bar: ScrollBar,
    kept: Kept,
}

/// The line with the cursor, from the first event of the wheel until the text rests. Neovim takes its cursor along at
/// the edge of its window, and that would shake. So it stays on its line here, also when that goes out of view.
#[derive(Default)]
struct Kept {
    /// Its rows as they were, by their place in the layer of the text.
    line: Vec<(i64, Row)>,
    /// The rows of the grid that have the band of Neovim's cursor now, without it.
    others: Vec<(usize, Row)>,
    cursor: Option<At>,
    /// For the footer.
    at: Option<(u64, u64)>,
}

/// Neovim's own rows of the messages and its questions, on a card over the text. **A stand-in**: step 4 of the
/// editor draws them itself, and then this goes (`docs/architecture.md`, section 7).
#[derive(Default)]
enum Messages {
    #[default]
    Nothing,
    /// Neovim waits for an answer in it, or for the rest of a command.
    Asks(Sheet),
    /// Neovim takes it away with the next key (`editor.lua`).
    Says(Sheet),
}

impl Messages {
    fn sheet(&mut self) -> Option<&mut Sheet> {
        match self {
            Self::Asks(sheet) | Self::Says(sheet) => Some(sheet),
            Self::Nothing => None,
        }
    }

    /// `has_cursor`: somebody types a command in it, or answers a question. `is_long`: it is a message of some rows,
    /// and nothing else.
    fn of(sheet: Sheet, has_cursor: bool, is_long: bool) -> Messages {
        match () {
            () if is_long => Self::Says(sheet),
            () if has_cursor => Self::Asks(sheet),
            () if is_no_message(&sheet.text()) => Self::Nothing,
            // Else only a question makes it larger.
            () if sheet.rows.len() > 1 => Self::Asks(sheet),
            () => Self::Says(sheet),
        }
    }
}

/// What Neovim writes beside its messages, and the footer of Kea has.
#[derive(Debug, Default, PartialEq)]
struct Foot {
    /// Which match this is, and of how many: `1 of 45`.
    found: Option<String>,
    /// The keys of a command that is not whole.
    keys: String,
    /// The register that the keys go into.
    records: Option<char>,
}

/// The number at the end of what one searched, `/word      [1/45]`. Neovim writes it at the right end of the row. A
/// message that only looks like it, such as `/tmp/a [1/45]`, ends before.
fn found(says: &str) -> Option<String> {
    let free = says.len() - says.trim_end().len();
    if free > 2 {
        return None;
    }
    let (_, count) = says.trim_end().strip_suffix(']')?.rsplit_once('[')?;
    let (this, all) = count.split_once('/')?;
    let is_number = |n: &str| {
        let digits = n.trim_start_matches('>');
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };
    (says.starts_with(['/', '?']) && is_number(this) && is_number(all))
        .then(|| format!("{this} of {all}"))
}

/// Nothing, or a command that ran.
fn is_no_message(says: &str) -> bool {
    let says = says.trim();
    says.is_empty() || (says.starts_with(':') && !says.contains('\n'))
}

/// Where the row ends when the rest of its line does not fit into the window. Neovim says it with `@@@` there, and
/// Kea lets the text fade.
fn cut(cells: &[screen::Cell], looks: &HashMap<u64, Meaning>) -> usize {
    let is_mark =
        |cell: &&screen::Cell| cell.text == "@" && looks[&cell.highlight].part == Some(Part::Mark);
    match cells.iter().rev().take_while(is_mark).count() {
        3 => cells.len() - 3,
        _ => cells.len(),
    }
}

/// How much of a row of messages is a message. Neovim writes the keys of an unfinished command and the
/// place of the cursor at its right end.
fn message(cells: &[screen::Cell]) -> usize {
    let is_free = |at: usize| at > 0 && cells[at - 1].text.trim().is_empty();
    let mut end = cells.len();
    if let Some(at) = end.checked_sub(18).filter(|at| is_free(*at)) {
        let place: String = cells[at..].iter().map(|cell| cell.text.as_str()).collect();
        if place.starts_with(|c: char| c.is_ascii_digit()) && place.contains(',') {
            end = at;
        }
    }
    end.checked_sub(11).filter(|at| is_free(*at)).unwrap_or(end)
}

/// What gets the next key.
#[derive(Clone, Copy, Default, PartialEq)]
enum Keys {
    To(KeysGoTo),
    /// Another pane is the current one of this Neovim, until somebody types in this one.
    #[default]
    Other,
}

/// What Neovim does with a key, as the footer says it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Normal,
    Insert,
    Replace,
    Visual,
    /// Text is selected, and a key takes its place.
    Select,
    Command,
    Terminal,
}

impl Mode {
    /// `name`: as in `mode_change`.
    fn of(name: &str) -> Mode {
        match name {
            "visual_select" => Mode::Select,
            "replace" => Mode::Replace,
            "terminal" => Mode::Terminal,
            "showmatch" => Mode::Insert,
            name if name.starts_with("insert") => Mode::Insert,
            name if name.starts_with("visual") => Mode::Visual,
            name if name.starts_with("cmdline") => Mode::Command,
            _ => Mode::Normal,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Mode::Normal => "Normal",
            Mode::Insert => "Insert",
            Mode::Replace => "Replace",
            Mode::Visual => "Visual",
            Mode::Select => "Select",
            Mode::Command => "Command",
            Mode::Terminal => "Terminal",
        }
    }
}

/// What is in the pane.
#[derive(Default)]
enum Body {
    /// Neovim has no window for this pane.
    #[default]
    Nothing,
    Text(Sheet),
    /// Neovim cannot draw before somebody ends what it waits for. It says this.
    Waits(String),
}

struct Float {
    placed: Placed,
    sheet: Sheet,
    /// Neovim left a cell on each side for a border. Kea draws its own around it.
    has_ring: bool,
}

/// A grid.
struct Sheet {
    grid: u64,
    cols: u16,
    rows: Vec<Row>,
}

#[derive(Clone)]
struct Row {
    /// As Neovim gave it.
    from: Vec<screen::Cell>,
    line: Line,
    cells: Vec<Cell>,
    /// What stands before the text.
    gutter: Vec<gutter::Drawn>,
    /// The column after the first line of a closed fold, and how many lines it has.
    fold: Option<(usize, u64)>,
    /// Behind the whole row, from one edge to the other.
    band: Option<kea_term::Rgb>,
    /// Rune does not shape a row again while it is the same one.
    drawn: Option<(Option<Cursor>, Rc<GridRow>)>,
}

/// The cursor, and where.
#[derive(Clone, Copy, PartialEq)]
struct At {
    grid: u64,
    row: u16,
    col: u16,
    shape: CursorShape,
}

/// A grid under the mouse.
#[derive(Clone, Copy)]
pub struct Spot {
    grid: u64,
    size: (u16, u16),
    /// Where its first cell is in the element that hears the mouse.
    from: (f32, f32),
    cell: (f32, f32),
}

impl Spot {
    /// The row and the column. Beside the grid it is the nearest one, as for a drag that leaves it.
    fn at(&self, x: f32, y: f32) -> (u16, u16) {
        let count = |at: f32, from: f32, one: f32, all: u16| {
            // As a cast stops at the limits of the type.
            (((at - from) / one) as u16).min(all.saturating_sub(1))
        };
        (
            count(y, self.from.1, self.cell.1, self.size.1),
            count(x, self.from.0, self.cell.0, self.size.0),
        )
    }
}

impl Editor {
    pub fn new(pane: Pane) -> Editor {
        Editor {
            pane,
            room: None,
            wheel: [0.0; 2],
            under: None,
            held: None,
            shift: 0.0,
            drawn: RefCell::new(Drawn {
                glide: Glide::from_afar(ANSWERS),
                ..Drawn::default()
            }),
            asks: Vec::new(),
            half: Half::default(),
        }
    }

    /// Whether the footer or the text changed, and when that is next.
    pub fn look(&mut self, now: f64) -> (bool, Option<f64>) {
        let Step {
            changed: landed,
            next: moves,
        } = self.glide(now);
        let drawn = self.drawn.get_mut();
        let keys = &drawn.foot.keys;
        let half = &mut self.half;
        if half.keys != *keys {
            // One more key of the same command shows at once.
            if half.keys.is_empty() || !keys.starts_with(&half.keys) {
                half.since = now;
            }
            half.keys.clone_from(keys);
        }
        let due = half.since + STAYS;
        let shows = !half.keys.is_empty() && now >= due;
        let changed = std::mem::replace(&mut half.shows, shows) != shows;
        let next = (!half.keys.is_empty() && !shows).then_some(due);
        (
            changed || landed,
            next.into_iter().chain(moves).reduce(f64::min),
        )
    }

    /// Takes what is new.
    pub fn take(&mut self, theme: &Theme, now: f64) -> Option<(Contact, Option<String>)> {
        let mut shown = self.pane.shown();
        if !std::mem::take(&mut shown.is_new) {
            return None;
        }
        self.asks.append(&mut shown.asks);
        if let Some((screen, scrolled)) = shown.picture() {
            #[cfg(feature = "timing")]
            crate::timing::wheel::came(scrolled.values().sum());
            let drawn = self.drawn.get_mut();
            drawn.scroll(screen, theme, &scrolled, self.under.is_some(), now);
            drawn.take(
                screen,
                theme,
                self.room
                    .map(|room| (room.size.cols.get().into(), room.size.rows.get().into())),
            );
        }
        Some((shown.contact.clone(), shown.trouble.clone()))
    }

    /// The look is another one, so the picture is taken again and nothing of the old one stays.
    pub fn renew(&mut self) {
        let drawn = self.drawn.get_mut();
        drawn.glide.land();
        (drawn.body, drawn.messages) = (Body::Nothing, Messages::Nothing);
        drawn.floats.clear();
        self.pane.shown().is_new = true;
    }

    pub fn trouble(&self) -> impl FnOnce(String) + Send + use<> {
        self.pane.trouble()
    }

    /// Gives Neovim the clipboard that it asked for.
    pub fn give(&self, answer: oneshot::Sender<String>, text: String) {
        if text.len() > MOST_COPIED {
            self.trouble()(TOO_LONG.to_owned());
        }
        // Without an answer, it pastes nothing. The server also drops what is too long.
        let _ = answer.send(text);
    }

    /// The command line that is open in this pane.
    pub fn command(&self) -> Option<CommandLine> {
        self.drawn.borrow().command.clone()
    }

    /// The keys, and what an input method has not finished, are in the command line and not in the text.
    fn beside_command<'a>(&self, shows: &Shows<'a>) -> Shows<'a> {
        let has_command = self.drawn.borrow().command.is_some();
        Shows {
            has_keys: shows.has_keys && !has_command,
            composed: if has_command { "" } else { shows.composed },
            ..*shows
        }
    }

    pub fn blinks(&mut self) -> bool {
        let drawn = self.drawn.get_mut();
        drawn.cursor.is_some() || drawn.command.is_some()
    }

    /// For the footer.
    pub fn says(&self) -> Option<String> {
        let drawn = self.drawn.borrow();
        let at = match drawn.glide.rests() {
            true => drawn.at,
            false => drawn.kept.at,
        };
        let (row, col) = at?;
        let place = format!("{row}:{col}");
        let Foot { found, records, .. } = &drawn.foot;
        if drawn.keys == Keys::Other {
            return Some(place);
        }
        let parts = [
            records.map(|register| format!("Recording @{register}")),
            found.clone(),
            self.half.shows.then(|| self.half.keys.clone()),
            Some(drawn.mode.word().to_owned()),
            Some(place),
        ];
        Some(parts.into_iter().flatten().collect::<Vec<_>>().join("   "))
    }

    /// The keys go to something that is not in the picture.
    pub fn is_elsewhere(&self) -> bool {
        self.drawn.borrow().keys == Keys::To(KeysGoTo::Elsewhere)
    }

    /// The pane has the keys of the window now, so Neovim shows its cursor in it. Without this, it does only with the
    /// next key. Also when the picture says that the pane has the keys: it can be from before they went to another
    /// pane and came back.
    pub fn enter(&self) {
        // An input without a key in it only goes to the pane.
        self.pane.send(Input::Keys(Vec::new()));
    }

    /// Copies what is selected.
    pub fn copy(&mut self) {
        let drawn = self.drawn.get_mut();
        if drawn.mode == Mode::Visual && drawn.keys != Keys::Other {
            self.send(Did::Text("\"+y".to_owned()));
        }
    }

    /// The pane and the tab have this room.
    pub fn fit(&mut self, room: EditorRoom) {
        if self.room != Some(room) {
            self.room = Some(room);
            self.pane.resize(room);
        }
    }

    /// Sends what somebody typed.
    pub fn send(&mut self, did: Did) {
        let mut shown = self.pane.shown();
        shown.is_new |= shown.trouble.take().is_some();
        drop(shown);
        self.stop();
        match did {
            Did::Text(text) => {
                let keys = text.chars().map(String::from);
                self.pane.send(Input::Keys(keys.collect()));
            }
            Did::Key(key) => self.pane.send(Input::Keys(vec![key.to_string()])),
            Did::Paste(text) if text.len() > MOST_COPIED => self.trouble()(TOO_LONG.to_owned()),
            Did::Paste(text) => {
                let mut pieces = pieces(&text).peekable();
                while let Some(piece) = pieces.next() {
                    self.pane.send(Input::Paste {
                        text: piece.to_owned(),
                        is_last: pieces.peek().is_none(),
                    });
                }
            }
            Did::Chose(_) => {}
        }
        // Another client can have given the pane its size. Who types gets it back.
        if let (Some(room), Body::Text(sheet)) = (self.room, &self.drawn.get_mut().body) {
            let has = (usize::from(sheet.cols), sheet.rows.len());
            if has != (room.size.cols.get().into(), room.size.rows.get().into()) {
                self.pane.resize(room);
            }
        }
    }

    /// The button goes down, and what moves will stop. The text can be between two rows, and then it goes to its place
    /// under the mouse, which stays on the row that one sees until the button is up.
    pub fn hold(&mut self, spot: Spot) {
        self.shift = match self.own() == Some(spot.grid) {
            true => self.drawn.borrow().glide.to_whole() as f32 * spot.cell.1,
            false => 0.0,
        };
    }

    /// How far down the text of the grid is drawn, in points. When it stops, that is in `shift`.
    fn shifted(&self, spot: Spot) -> f32 {
        let glide = &self.drawn.borrow().glide;
        match self.own() == Some(spot.grid) && !glide.stops() {
            true => glide.behind() as f32 * spot.cell.1,
            false => 0.0,
        }
    }

    /// The left button, or the middle one, with which Neovim pastes the selection. `is_there`: the press gave the
    /// keys to this pane, so Neovim gets it too.
    pub fn drag(&mut self, spot: Spot, drag: &Drag, button: PointerButton, is_there: bool) {
        let at = spot.at(drag.x, drag.y - self.shift - self.shifted(spot));
        let action = match (drag.phase, self.held) {
            (Phase::Down, _) if is_there => "press",
            (Phase::Move, Some((grid, before))) if grid == spot.grid && before != at => "drag",
            (Phase::Up, Some(_)) => "release",
            _ => return,
        };
        self.held = match drag.phase {
            Phase::Up => None,
            _ => Some((spot.grid, at)),
        };
        let button = match button {
            PointerButton::Middle => "middle",
            _ => "left",
        };
        self.mouse(button, action, spot.grid, at, drag.press_mods);
    }

    /// The wheel or the trackpad over this pane, or over what floats there.
    pub fn wheel(&mut self, spot: Spot, event: &WheelEvent, is_calm: bool, now: f64) -> Step {
        let at = spot.at(event.x, event.y - self.shifted(spot));
        let (w, h) = spot.cell;
        let ticks = |ticks: Option<f32>| ticks.filter(|_| !event.precise);
        // With one of these keys, Neovim goes by a page or does what a mapping says, so it gets one for each notch.
        let has_key = event.mods.ctrl || event.mods.alt || event.mods.shift;
        let slides = self.own() == Some(spot.grid) && !has_key;
        let notch = if has_key {
            (COLUMNS, NOTCH)
        } else {
            (1.0, 1.0)
        };
        // Above 0 moves the text down or to the right, so what is before it comes.
        let side = ticks(event.ticks_x).map_or(event.dx / w, |ticks| ticks * COLUMNS) / notch.0;
        let up = match slides {
            true => 0.0,
            false => ticks(event.ticks).map_or(event.dy / h, |ticks| ticks * NOTCH) / notch.1,
        };
        for (axis, cells, [before, after]) in
            [(0, side, ["left", "right"]), (1, up, ["up", "down"])]
        {
            self.wheel[axis] += cells;
            let cells = self.wheel[axis].trunc();
            self.wheel[axis] -= cells;
            let action = if cells > 0.0 { before } else { after };
            for _ in 0..cells.abs() as usize {
                self.mouse("wheel", action, spot.grid, at, event.mods);
            }
        }
        if !slides {
            return Step::default();
        }
        self.under = Some(at);
        self.drawn.get_mut().moved(event, h, is_calm, now);
        self.glide(now)
    }

    /// The wheel is over another pane of this Neovim, which can move this one with it.
    pub fn goes_along(&mut self, event: &WheelEvent, height: f32, is_calm: bool, now: f64) -> Step {
        self.under = None;
        self.drawn.get_mut().moved(event, height, is_calm, now);
        self.glide(now)
    }

    /// Moves the text on, for this frame, and asks Neovim for the rows that come next.
    fn glide(&mut self, now: f64) -> Step {
        let Drawn { glide, bar, .. } = self.drawn.get_mut();
        if glide.rests() {
            return Step::default();
        }
        let mut step = glide.step(now);
        bar.shift(-glide.behind());
        if self.ask(now) {
            // It hears when they do not come.
            step.next = step.next.or(self.drawn.get_mut().glide.step(now).next);
        }
        step
    }

    /// Asks for the rows that come next. False: there are none.
    fn ask(&mut self, now: f64) -> bool {
        let Drawn { glide, body, .. } = self.drawn.get_mut();
        let (Some(at), Body::Text(sheet)) = (self.under, body) else {
            return false;
        };
        let grid = sheet.grid;
        // With more at once, rows between two pictures would be missing.
        let rows = glide.asks(now, sheet.rows.len());
        self.roll(rows, grid, at);
        rows != 0
    }

    /// Asks Neovim for the next rows, or for those before when negative.
    fn roll(&self, rows: i64, grid: u64, at: (u16, u16)) {
        #[cfg(feature = "timing")]
        crate::timing::wheel::asked(rows);
        let action = if rows > 0 { "down" } else { "up" };
        for _ in 0..rows.unsigned_abs() {
            self.mouse("wheel", action, grid, at, Mods::default());
        }
    }

    /// What is left of a gesture ends. Neovim goes back to the rows that one sees, before it gets what comes next.
    pub fn stop(&mut self) {
        let rows = self.drawn.get_mut().glide.stop();
        // In a diff, the pane under the wheel takes the other one along.
        if let (Some(at), Some(grid)) = (self.under, self.own()) {
            self.roll(rows, grid, at);
        }
    }

    /// How far the text went, in points.
    #[cfg(feature = "timing")]
    pub fn place(&self) -> f64 {
        self.drawn.borrow().glide.place()
    }

    /// The grid of the pane.
    fn own(&self) -> Option<u64> {
        match &self.drawn.borrow().body {
            Body::Text(sheet) => Some(sheet.grid),
            Body::Nothing | Body::Waits(_) => None,
        }
    }

    fn mouse(&self, button: &str, action: &str, grid: u64, at: (u16, u16), held: Mods) {
        let modifiers = [(held.shift, 'S'), (held.ctrl, 'C'), (held.alt, 'A')];
        let modifiers = modifiers.iter().filter(|(is_held, _)| *is_held);
        self.pane.send(Input::Mouse(Mouse {
            button: button.to_owned(),
            action: action.to_owned(),
            modifier: modifiers.map(|(_, letter)| letter).collect(),
            grid,
            row: at.0,
            col: at.1,
        }));
    }

    /// The text of the pane, and its grid for the mouse.
    pub fn view(&self, shows: &Shows) -> (El, Option<Spot>) {
        let shows = &self.beside_command(shows);
        let theme = shows.theme;
        let mut drawn = self.drawn.borrow_mut();
        let Drawn {
            body,
            cursor,
            glide,
            bar,
            kept,
            command,
            ..
        } = &mut *drawn;
        let all = el().w_full().h_full();
        let sheet = match body {
            Body::Nothing => return (all, None),
            Body::Waits(says) => {
                let line = |says: String, color| text(says).font(theme.font).color(rgb(color));
                let why = "There is no picture yet. Neovim waits for a key.".to_owned();
                // The window draws a command line.
                let said = (!says.is_empty() && command.is_none()).then(|| {
                    let says = text(says.clone()).font(theme.text);
                    says.color(rgb(theme.ink)).mt(8.0)
                });
                let hint = "Esc or Enter mostly ends that.".to_owned();
                let lines = col().items_center().px(24.0).child(line(why, theme.ink));
                let lines = lines.children(said);
                let lines = lines.child(line(hint, theme.quiet).mt(8.0));
                return (all.center().child(lines), None);
            }
            Body::Text(sheet) => sheet,
        };
        let [top, _, _, left] = ROOM;
        let spot = sheet.spot((left, top), shows.cell);
        let height = sheet.rows.len() as f32 * shows.cell.1;
        let layer = el().w_full().h_full().live_offset(glide.offset());
        let rests = glide.rests();
        let (first, above, below) = glide.around();
        let slid = Slid {
            first,
            above,
            below,
            kept: (!rests).then_some(kept),
        };
        let layer = layer.children(sheet.view((left, 0.0), None, *cursor, shows, slid));
        let text = el()
            .absolute(0.0, top)
            .w_full()
            .h(height)
            .clip_y()
            .child(layer);
        let bar = bar.view(top, shows.is_calm, theme);
        (all.child(text).child(bar), Some(spot))
    }

    /// What is over the panes, from the lowest to the highest, each with its grid. `own`: where the pane is, when it
    /// shows. `area`: that of the tab, which it is all placed in. `is_active`: without the keys, a message would stay
    /// over the pane that has them.
    pub fn over(
        &self,
        own: Option<Rect>,
        area: Rect,
        shows: &Shows,
        is_active: bool,
    ) -> Vec<(El, u64, Spot)> {
        let shows = &self.beside_command(shows);
        let own = own.map(|own| Rect {
            x: own.x - area.x,
            y: own.y - area.y,
            ..own
        });
        let area = Rect {
            x: 0.0,
            y: 0.0,
            ..area
        };
        let mut drawn = self.drawn.borrow_mut();
        let Drawn {
            floats,
            messages,
            cursor,
            lowest,
            ..
        } = &mut *drawn;
        let theme = shows.theme;
        let mut over = Vec::new();
        for float in floats {
            let pad = if float.has_ring { (0.0, 0.0) } else { PAD };
            let size = (float.sheet.cols, float.sheet.rows.len() as u16);
            let Some(place) = place(float.placed, size, pad, own, area, shows.cell) else {
                continue;
            };
            let view = card(place, theme).children(float.sheet.view(
                pad,
                Some(4.0),
                *cursor,
                shows,
                Slid::default(),
            ));
            over.push((view, float.sheet.grid, float.sheet.spot(pad, shows.cell)));
        }
        let shows_messages = is_active || matches!(messages, Messages::Asks(_));
        if let Some(sheet) = messages.sheet().filter(|_| shows_messages) {
            let from = (ROOM[3] - MARGIN, 8.0);
            let height = sheet.rows.len() as f32 * shows.cell.1 + 2.0 * from.1;
            let own = own.filter(|own| {
                let is_narrow = f32::from(sheet.cols) * shows.cell.0 <= own.w;
                is_narrow && layout::TITLE + height + 2.0 * MARGIN <= own.h
            });
            let pane = own.unwrap_or(area);
            let own = own.zip(*lowest);
            let place = Rect {
                x: pane.x + MARGIN,
                y: message_top(height, own, pane, shows.cell.1).max(0.0),
                w: pane.w - 2.0 * MARGIN,
                h: height,
            };
            let view = card(place, theme).children(sheet.view(
                from,
                None,
                *cursor,
                shows,
                Slid::default(),
            ));
            over.push((view, sheet.grid, sheet.spot(from, shows.cell)));
        }
        over
    }

    /// The grid of the pane for the mouse.
    #[cfg(feature = "timing")]
    pub fn spot(&self, cell: (f32, f32)) -> Option<Spot> {
        match &self.drawn.borrow().body {
            Body::Text(sheet) => Some(sheet.spot((ROOM[3], ROOM[0]), cell)),
            Body::Nothing | Body::Waits(_) => None,
        }
    }

    /// The command line, or else the text of the first row.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        if let Some(line) = self.command() {
            return Some(line.whole());
        }
        match &self.drawn.borrow().body {
            Body::Text(sheet) => {
                let cells = sheet.rows.first()?.from.iter();
                Some(cells.map(|cell| cell.text.as_str()).collect())
            }
            Body::Nothing | Body::Waits(_) => None,
        }
    }
}

/// What floats inside a pane: a border and no shadow, since several can be open at once.
fn card(place: Rect, theme: &Theme) -> El {
    el().absolute(place.x, place.y)
        .size(place.w, place.h)
        .radius(ROUND)
        .clip_x()
        .clip_y()
        .fill(rgb(theme.surface))
        .border(LINE, rgb(theme.line))
}

/// Where the card of messages begins: at the bottom of the pane, or at the top of the pane when it would hide the
/// line with the cursor. Neovim does not know that the card is there, and scrolls what it finds to a row under it.
/// `own`: the pane, and the last row where that line can be.
fn message_top(height: f32, own: Option<(Rect, usize)>, area: Rect, row: f32) -> f32 {
    let bottom = area.y + area.h - MARGIN - height;
    let hides = own.filter(|(own, lowest)| {
        own.y + layout::TITLE + ROOM[0] + (lowest + 1) as f32 * row > bottom
    });
    hides.map_or(bottom, |(own, _)| own.y + layout::TITLE + MARGIN)
}

/// Where a float is in the window. It stays in the area where it fits, and else begins at its left upper corner.
/// `own`: the place of the pane. `None`: what it stands on does not show.
fn place(
    placed: Placed,
    (cols, rows): (u16, u16),
    pad: (f32, f32),
    own: Option<Rect>,
    area: Rect,
    (w, h): (f32, f32),
) -> Option<Rect> {
    let [top, _, _, left] = ROOM;
    let (x, y) = match placed.over {
        Over::Area => (area.x, area.y),
        Over::Window(_) => own.map(|own| (own.x, own.y + layout::TITLE))?,
    };
    let size = (
        f32::from(cols) * w + 2.0 * pad.0,
        f32::from(rows) * h + 2.0 * pad.1,
    );
    let inside = |at: f32, size: f32, start: f32, room: f32| at.min(start + room - size).max(start);
    Some(Rect {
        x: inside(
            x + left + placed.col as f32 * w - pad.0,
            size.0,
            area.x,
            area.w,
        ),
        y: inside(
            y + top + placed.row as f32 * h - pad.1,
            size.1,
            area.y,
            area.h,
        ),
        w: size.0,
        h: size.1,
    })
}

/// Cut between two characters.
fn pieces(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let end = text.floor_char_boundary(PIECE);
        let piece;
        (piece, text) = text.split_at(end);
        (!piece.is_empty()).then_some(piece)
    })
}

impl Drawn {
    /// An event of the wheel or the trackpad, over the text.
    fn moved(&mut self, event: &WheelEvent, height: f32, is_calm: bool, now: f64) {
        if let (true, Body::Text(sheet)) = (self.glide.rests(), &self.body) {
            let rows = sheet.rows.iter().zip(0..);
            // A window without the keys can have a band too.
            let line = rows.filter(|(row, _)| row.line.is_this || row.band.is_some());
            self.kept = Kept {
                line: line.map(|(row, at)| (at, row.clone())).collect(),
                others: Vec::new(),
                cursor: self.cursor.filter(|at| at.grid == sheet.grid),
                at: self.at,
            };
        }
        self.glide.moved(event, height, is_calm, now);
    }

    /// Before it takes the picture: what leaves the window is still here.
    /// `asks`: the wheel is over this pane.
    fn scroll(
        &mut self,
        screen: &Screen,
        theme: &Theme,
        scrolled: &BTreeMap<u64, i64>,
        asks: bool,
        now: f64,
    ) {
        let own = screen.pane().grid;
        let grid = own.and_then(|own| screen.grid(own));
        let lines = own.and_then(|own| scrolled.get(&own)).copied().unwrap_or(0);
        let is_same = |sheet: &&Sheet| {
            Some(sheet.grid) == own
                && grid.is_some_and(|grid| grid.rows().len() == sheet.rows.len())
        };
        let before = match &self.body {
            Body::Text(sheet) => Some(sheet).filter(is_same),
            Body::Nothing | Body::Waits(_) => None,
        };
        let Some(before) = before else {
            return self.glide.land();
        };
        if lines == 0 {
            return;
        }
        let rows = &before.rows;
        let count = (lines.unsigned_abs() as usize).min(rows.len());
        let out = if lines > 0 {
            &rows[..count]
        } else {
            &rows[rows.len() - count..]
        };
        // Only the wheel slides the text: with a key, the cursor stays in its row.
        let out = match self.glide.rests() {
            true => Vec::new(),
            false => (out.iter().map(|row| row.left(&self.looks, screen, theme))).collect(),
        };
        if !self.glide.scrolled(lines, out, asks, now) {
            // The line with the cursor is not where it was.
            self.kept = Kept::default();
        }
        let height = rows.len() as f32 * cell(theme.text).1;
        if let Some(port) = own.and_then(|own| screen.viewport(own)) {
            let [before, end, all] =
                [2, 3, 6].map(|at| port.get(at).and_then(Value::as_u64).unwrap_or(0));
            self.glide.shows(Ends {
                top: before == 0,
                bottom: before + 1 >= all,
            });
            let shown = end.min(all).saturating_sub(before);
            // Who writes at the end of a window looks at the text.
            if Mode::of(screen.mode()) != Mode::Insert {
                let part = Seen { before, shown, all };
                self.bar.moved(part, height, -self.glide.behind());
            }
        }
    }

    /// `size`: the columns and rows of the pane.
    fn take(&mut self, screen: &Screen, theme: &Theme, size: Option<(usize, usize)>) {
        let pane = screen.pane();
        let own = pane.grid.and_then(|id| Some((id, screen.grid(id)?)));
        let floats = match pane.is_current {
            true => screen.floats(),
            false => Vec::new(),
        };
        let floats: Vec<_> = (floats.into_iter())
            .filter_map(|(id, _)| Some((id, screen.placed(id)?, screen.grid(id)?)))
            .collect();
        let messages = (screen.message_rows().filter(|_| pane.is_current)).and_then(|messages| {
            let all = screen.grid(screen::WHOLE)?.rows().len();
            Some((
                messages.grid,
                screen.grid(messages.grid)?,
                all - messages.row,
            ))
        });

        let mode = Mode::of(screen.mode());
        let selects = pane.is_current && matches!(mode, Mode::Visual | Mode::Select);
        let this = if selects {
            ThisLine::Numbered
        } else {
            ThisLine::Banded
        };
        // The same number can mean something else now, such as after another colour scheme.
        let grids = (own.iter().map(|(_, grid)| *grid))
            .chain(floats.iter().map(|(.., grid)| *grid))
            .chain(messages.iter().map(|(_, grid, _)| *grid));
        let mut looks = HashMap::new();
        for cells in grids.flat_map(Grid::rows) {
            for same in cells.chunk_by(|a, b| a.highlight == b.highlight) {
                let id = same[0].highlight;
                looks
                    .entry(id)
                    .or_insert_with(|| Meaning::of(id, screen, theme, this));
            }
        }
        let is_same = |(id, look)| self.looks.get(id).is_none_or(|before| before == look);
        let mut old: Vec<Sheet> = Vec::new();
        if looks.iter().all(is_same) {
            if let Body::Text(sheet) = std::mem::take(&mut self.body) {
                old.push(sheet);
            }
            old.extend(self.floats.drain(..).map(|float| float.sheet));
        }
        self.looks = looks;
        let is_long = screen.is_long_message();
        self.cursor = cursor(screen, &self.looks);
        match own {
            // It waits at the end of the message, which Kea does not say.
            _ if is_long => self.cursor = self.home.filter(|at| Some(at.grid) == pane.grid),
            _ => {
                self.home = self
                    .cursor
                    .filter(|at| Some(at.grid) == pane.grid)
                    .or(self.home)
            }
        }
        let on_line = self.cursor;
        let mut sheet = |id, grid: &Grid, count, has_ring| {
            let at = old.iter().position(|sheet| sheet.grid == id);
            let old = at.map(|at| old.swap_remove(at));
            let this = on_line.filter(|cursor| cursor.grid == id);
            let this = this.map(|cursor| usize::from(cursor.row));
            let folds = screen.folds(id);
            Sheet::new(
                id,
                grid,
                count,
                has_ring,
                this,
                folds,
                old,
                &self.looks,
                theme,
            )
        };

        self.body = match own {
            Some((id, grid)) => Body::Text(sheet(id, grid, grid.rows().len(), false)),
            None if pane.waits => {
                let mut says = screen.messages();
                if is_long {
                    says.pop();
                }
                Body::Waits(says.join("\n"))
            }
            None => Body::Nothing,
        };
        self.kept.others = match &self.body {
            Body::Text(sheet) if !self.glide.rests() => {
                let rows = sheet.rows.iter().enumerate();
                let lit = rows.filter(|(_, row)| row.line.is_this || row.band.is_some());
                lit.map(|(at, row)| (at, row.left(&self.looks, screen, theme)))
                    .collect()
            }
            _ => Vec::new(),
        };
        let on = screen.cursor().grid;
        self.command = screen.command_line().filter(|_| pane.is_current);
        self.foot = Foot {
            records: pane.records,
            ..Foot::default()
        };
        self.messages = match messages {
            // It says it in the pane.
            Some(_) if matches!(self.body, Body::Waits(_)) => Messages::Nothing,
            Some((id, grid, count)) => {
                let count = if is_long { count - 1 } else { count };
                let rows = grid.rows().iter().take(count);
                let mut rows: Vec<&[screen::Cell]> = rows.map(Vec::as_slice).collect();
                // A script can wait for a key and ask nothing, such as a plugin that jumps.
                let says = rows
                    .iter()
                    .copied()
                    .flatten()
                    .map(|cell| cell.text.as_str());
                let is_question = self.cursor.is_some_and(|at| at.grid == id)
                    && !is_no_message(&says.collect::<String>());
                let is_there = on == id || is_question;
                // A command line that Kea draws is not in these rows.
                let types = screen.mode().starts_with("cmdline") && self.command.is_none();
                let has_cursor = !is_long && (is_there || types);
                if let ([row], false, false) = (&mut rows[..], has_cursor, is_long) {
                    let end = message(row);
                    let text = |cells: &[screen::Cell]| {
                        cells
                            .iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>()
                    };
                    self.foot.found = found(&text(&row[..end]));
                    let rest = text(&row[end..]);
                    let keys = rest.get(..11).unwrap_or(&rest).trim();
                    // With a selection, Neovim has its size there.
                    let is_size = |b: u8| b.is_ascii_digit() || b == b'x' || b == b'-';
                    // Neovim has the `:` there too.
                    if self.command.is_none() && !(selects && keys.bytes().all(is_size)) {
                        self.foot.keys = keys.to_owned();
                    }
                    *row = &row[..end];
                }
                let at = self.cursor.filter(|at| at.grid == id);
                let mut at = at.map_or((count, 0), |at| (at.row.into(), at.col.into()));
                // Neovim begins a question with an empty row.
                let is_empty = |row: &[screen::Cell]| row.iter().all(|cell| cell.text == " ");
                while rows.len() > 1 && at.0 > 0 && is_empty(rows[0]) {
                    rows.remove(0);
                    at.0 -= 1;
                }
                // Neovim has the width of the whole tab for it, and the card has that of the pane. What is too long for
                // the pane then stays as it is, and lies over the tab.
                let in_pane = size.map(|(cols, most)| (Grid::wrap(&rows, cols, at), most));
                let (grid, at) = match in_pane {
                    Some((wrapped, most)) if wrapped.0.rows().len() < most => wrapped,
                    _ => Grid::wrap(&rows, grid.cols(), at),
                };
                if let Some(cursor) = self.cursor.as_mut().filter(|cursor| cursor.grid == id) {
                    (cursor.row, cursor.col) = (at.0 as u16, at.1 as u16);
                }
                let sheet = sheet(id, &grid, grid.rows().len(), false);
                match self.foot.found {
                    Some(_) => Messages::Nothing,
                    None => Messages::of(sheet, has_cursor, is_long),
                }
            }
            None => Messages::Nothing,
        };
        self.floats = (floats.into_iter())
            .filter_map(|(id, placed, grid)| {
                let has_ring = has_ring(grid, &self.looks);
                let is_veil = |cell: &screen::Cell| {
                    cell.text.trim().is_empty() && self.looks[&cell.highlight].is_veil
                };
                if grid.rows().iter().flatten().all(is_veil) {
                    return None;
                }
                Some(Float {
                    placed,
                    sheet: sheet(id, grid, grid.rows().len(), has_ring),
                    has_ring,
                })
            })
            .collect();
        // Also a question of a script, for which Neovim keeps the mode.
        let asks = matches!((&self.messages, self.cursor), (Messages::Asks(sheet), Some(at)) if at.grid == sheet.grid);
        self.keys = match pane.is_current {
            // The next key ends the message, and then does its own work.
            true if is_long => Keys::To(KeysGoTo::Pane),
            true if asks => Keys::To(KeysGoTo::CommandLine),
            true => Keys::To(screen.keys_go_to()),
            false => Keys::Other,
        };
        self.mode = if asks { Mode::Command } else { mode };
        let place = pane.grid.and_then(|grid| screen.viewport(grid));
        let place = |at: usize| place?.get(at)?.as_u64();
        self.at = place(4).zip(place(5)).map(|(row, col)| (row + 1, col + 1));
        self.lowest = match &self.body {
            // After it, each line has one row or more, and then come those after the end of the file.
            Body::Text(sheet) => place(3).zip(place(4)).and_then(|(end, line)| {
                let is_beyond = |row: &&Row| {
                    let first = row.from.first();
                    first.is_some_and(|cell| self.looks[&cell.highlight].is_beyond)
                };
                let beyond = sheet.rows.iter().rev().take_while(is_beyond).count();
                // Neovim mostly counts one line more than it shows.
                let lines = usize::try_from(end.saturating_sub(line + 2)).ok()?;
                Some((sheet.rows.len() - beyond).saturating_sub(lines + 1))
            }),
            Body::Nothing | Body::Waits(_) => None,
        };
    }
}

/// Whether the cells at the edge are for a border: those of the upper row or the left column are its lines.
fn has_ring(grid: &Grid, looks: &HashMap<u64, Meaning>) -> bool {
    let is_frame = |cell: Option<&screen::Cell>| cell.is_some_and(|c| looks[&c.highlight].is_frame);
    let rows = grid.rows();
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return false;
    };
    rows.len() > 2
        && is_frame(first.first())
        && is_frame(first.last())
        && is_frame(last.first())
        && is_frame(last.last())
}

/// `None`: Neovim shows none now.
fn cursor(screen: &Screen, looks: &HashMap<u64, Meaning>) -> Option<At> {
    if screen.is_busy() || !screen.pane().is_current {
        return None;
    }
    let screen::Cursor {
        mut grid,
        mut row,
        col,
    } = screen.cursor();
    // For a question of a script (`getchar()`), Neovim names the row of the whole screen.
    if let Some(messages) = screen.message_rows()
        && grid == screen::WHOLE
        && row >= messages.row
    {
        (grid, row) = (messages.grid, row - messages.row);
    }
    // While Neovim is busy, a new size puts it into the first cell, before the text.
    let cells = screen.grid(grid).and_then(|grid| grid.rows().get(row));
    let cell = cells.and_then(|cells| cells.get(col));
    let look = cell.and_then(|cell| looks.get(&cell.highlight));
    if screen.pane().grid == Some(grid) && look.is_some_and(|look| Part::is_before(look.part)) {
        return None;
    }
    let form = screen.cursor_form();
    let shape = form.and_then(|form| field(form, "cursor_shape")?.as_str());
    Some(At {
        grid,
        row: u16::try_from(row).ok()?,
        col: u16::try_from(col).ok()?,
        shape: match shape {
            Some("vertical") => CursorShape::Bar,
            Some("horizontal") => CursorShape::Underline,
            _ => CursorShape::Block,
        },
    })
}

/// What the wheel or the trackpad changes in how a grid is drawn.
#[derive(Default)]
struct Slid<'a> {
    /// The row of the layer where the grid begins, with others above and below it.
    first: i64,
    above: &'a mut [Row],
    below: &'a mut [Row],
    /// While the text moves.
    kept: Option<&'a mut Kept>,
}

impl Sheet {
    /// The first `count` rows of a grid. What did not change keeps its drawing, also in another row. `this`: the row
    /// with the cursor. `folds`: how many lines each closed one has.
    #[expect(clippy::too_many_arguments, reason = "all of it is one picture")]
    fn new(
        id: u64,
        from: &Grid,
        count: usize,
        has_ring: bool,
        this: Option<usize>,
        folds: &[u64],
        old: Option<Sheet>,
        looks: &HashMap<u64, Meaning>,
        theme: &Theme,
    ) -> Sheet {
        let mut old: Vec<_> =
            old.map_or(Vec::new(), |old| old.rows.into_iter().map(Some).collect());
        let last = from.rows().len().saturating_sub(1);
        let lines = lines(from.rows(), this, folds, looks);
        let rows = from.rows().iter().take(count).zip(lines).enumerate();
        let rows = rows.map(|(y, (cells, line))| {
            // A row of a border is not like the others.
            let is_edge = has_ring && (y == 0 || y == last);
            let is_it = |row: &Option<Row>| {
                (row.as_ref()).is_some_and(|row| row.line == line && row.from == *cells)
            };
            let at = match old.get(y) {
                Some(row) if is_it(row) => Some(y),
                _ if is_edge => None,
                _ => old.iter().position(is_it),
            };
            match at.and_then(|at| old[at].take()) {
                Some(row) => row,
                None => Row::new(cells, line, has_ring.then_some(is_edge), looks, theme),
            }
        });
        let rows = rows.collect();
        Sheet {
            grid: id,
            cols: u16::try_from(from.cols()).unwrap_or(u16::MAX),
            rows,
        }
    }

    /// What it shows.
    fn text(&self) -> String {
        let rows = self.rows.iter().map(|row| {
            let cells = row.cells.iter().map(|cell| cell.text.as_str());
            cells.collect::<String>().trim_end().to_owned()
        });
        rows.collect::<Vec<_>>().join("\n")
    }

    fn spot(&self, from: (f32, f32), cell: (f32, f32)) -> Spot {
        Spot {
            grid: self.grid,
            size: (self.cols, self.rows.len() as u16),
            from,
            cell,
        }
    }

    /// `inset`: a row with a colour behind all of it is round, and so far from the edges.
    fn view(
        &mut self,
        (x, y): (f32, f32),
        inset: Option<f32>,
        cursor: Option<At>,
        shows: &Shows,
        slid: Slid,
    ) -> Vec<El> {
        let theme = shows.theme;
        let look = Look {
            font: theme.text,
            cell: shows.cell,
            behind: theme.surface,
            block: theme.block,
        };
        let (w, h) = look.cell;
        let Slid {
            first,
            above,
            below,
            kept,
        } = slid;
        let from = above.len();
        // The row of the layer that is drawn first.
        let start = first - from as i64;
        let y = y + start as f32 * h;
        let mut rows: Vec<_> = above
            .iter_mut()
            .chain(&mut self.rows)
            .chain(below)
            .collect();
        let cursor = cursor.filter(|c| c.grid == self.grid);
        let cursor = match kept {
            None => cursor.map(|c| (from + usize::from(c.row), c)),
            Some(kept) => {
                for (at, row) in &mut kept.others {
                    if let Some(place) = rows.get_mut(from + *at) {
                        *place = row;
                    }
                }
                let place = |at: i64| usize::try_from(at - start).ok();
                for (at, row) in &mut kept.line {
                    if let Some(place) = place(*at).and_then(|at| rows.get_mut(at)) {
                        *place = row;
                    }
                }
                (kept.cursor).and_then(|c| Some((place(c.row.into())?, c)))
            }
        };
        let cursor = cursor.filter(|(at, _)| *at < rows.len());
        let cursor = cursor.map(|(at, c)| At {
            row: at as u16,
            ..c
        });
        let bands = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let top = y + f32::from(at) * h;
            let band = el()
                .absolute(0.0, top)
                .w_full()
                .h(h)
                .px(inset.unwrap_or(0.0));
            let round = if inset.is_some() { ROUND_ROW } else { 0.0 };
            let fill = el().w_full().h_full().radius(round).fill(rgb(row.band?));
            Some(band.child(fill))
        });
        let mut all: Vec<El> = bands.collect();
        let folds = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let (col, lines) = row.fold?;
            let says = match lines {
                1 => "1 line".to_owned(),
                lines => format!("{lines} lines"),
            };
            // In a low row, the words are smaller too.
            let font = TextStyle {
                size: theme.font.size.min(h * 0.6),
                ..theme.font
            };
            let width = advance(&says, font) + 2.0 * CHIP;
            let free = 1.5 * w;
            let wanted = col as f32 * w + free;
            let left = wanted.min(f32::from(self.cols) * w - width);
            let behind = row.band.unwrap_or(theme.surface);
            let says = text(says).font(font).color(rgb(theme.quiet));
            // The font has more room above its letters than below them.
            let chip = el().center().pb(1.0).radius(ROUND_ROW);
            let chip = chip.fill(rgb(look::mix(theme.ink, behind, 0.1)));
            let chip = chip.child(says).size(width, h - 4.0).absolute(free, 2.0);
            let all = width + free;
            let place = el().absolute(x + left - free, y + f32::from(at) * h);
            let place = place.size(all, h).child(chip);
            // At the end of a long line, it covers some of it, which fades before it.
            Some(match left < wanted {
                true => place.fill(rgb(behind)).mask_fade_x(free / all, 0.0),
                false => place,
            })
        });
        let folds: Vec<El> = folds.collect();
        let is_lit = shows.is_lit || !shows.has_keys;
        let rows = (rows.iter_mut().zip(0..)).map(|(row, at)| {
            let cursor = cursor.filter(|c| c.row == at && is_lit).map(|c| Cursor {
                col: c.col,
                shape: match shows.has_keys {
                    true => c.shape,
                    false => CursorShape::Hollow,
                },
                color: theme.cursor,
            });
            match &row.drawn {
                Some((before, drawn)) if *before == cursor => drawn.clone(),
                _ => {
                    let drawn = Rc::new(draw::row(
                        &row.cells,
                        cursor,
                        None,
                        &look,
                        row.shape(look.cell),
                    ));
                    row.drawn = Some((cursor, drawn.clone()));
                    drawn
                }
            }
        });
        let mut cells = grid(self.cols, w, h, rows.collect()).color(rgb(theme.ink));
        let mut composed = None;
        if let Some(c) = cursor.filter(|_| shows.has_keys) {
            // The window of the input method goes there.
            cells = cells.grid_caret(c.col, c.row).ime_cursor();
            composed = unfinished(shows, look.font, (c.col, c.row), (x, y));
        }
        all.push(cells.absolute(x, y));
        all.extend(composed);
        all.extend(folds);
        all
    }
}

/// What each row has from the line of the file that it is a part of.
fn lines(
    rows: &[Vec<screen::Cell>],
    this: Option<usize>,
    folds: &[u64],
    looks: &HashMap<u64, Meaning>,
) -> Vec<Line> {
    // Where each line begins.
    let mut firsts = Vec::with_capacity(rows.len());
    for (at, cells) in rows.iter().enumerate() {
        let first = match firsts.last() {
            Some(first) if gutter::goes_on(cells, looks) => *first,
            _ => at,
        };
        firsts.push(first);
    }
    let this = this.and_then(|this| firsts.get(this).copied());
    let mut folds = folds.iter().copied();
    let mut fold = |at: usize| {
        let is_folded = |cell: &screen::Cell| looks[&cell.highlight].part == Some(Part::Folded);
        rows[at].iter().any(is_folded).then(|| folds.next())?
    };
    let line = |(at, first): (usize, usize)| Line {
        fold: fold(at),
        is_this: this == Some(first),
        change: match at == first {
            true => None,
            // Lines that are gone are below the first row alone.
            false => gutter::change(&rows[first], looks).filter(|(is, _)| *is != Change::Removed),
        },
    };
    firsts.iter().copied().enumerate().map(line).collect()
}

/// Whether the number of the line with the cursor is not like the others.
fn marks_number(current_line: CurrentLine) -> bool {
    matches!(current_line, CurrentLine::Gutter | CurrentLine::All)
}

impl Row {
    /// As it leaves the window: the cursor is in another line now. `looks`: those that it was made with.
    fn left(&self, looks: &HashMap<u64, Meaning>, screen: &Screen, theme: &Theme) -> Row {
        let same = self.from.chunk_by(|a, b| a.highlight == b.highlight);
        let plain = same.map(|same| same[0].highlight);
        let plain = plain.map(|id| (id, Meaning::of(id, screen, theme, ThisLine::Plain)));
        let plain: HashMap<_, _> = plain.collect();
        if !self.line.is_this && plain.iter().all(|(id, look)| looks[id] == *look) {
            return self.clone();
        }
        let line = Line {
            is_this: false,
            ..self.line
        };
        Row::new(&self.from, line, None, &plain, theme)
    }

    fn shape(&self, cell: (f32, f32)) -> Shape {
        (self.gutter.iter()).fold(Shape::new(), |shape, drawn| drawn.draw(shape, cell))
    }

    /// `ring`: in a grid with a border, whether this is its first or last row.
    fn new(
        from: &[screen::Cell],
        line: Line,
        ring: Option<bool>,
        looks: &HashMap<u64, Meaning>,
        theme: &Theme,
    ) -> Row {
        let look = |cell: &screen::Cell| looks[&cell.highlight];
        let mut banded = from.iter().filter(|cell| look(cell).is_band);
        let band = match banded.clone().count() * 2 > from.len() {
            true => banded.next_back().and_then(|cell| look(cell).background),
            false => None,
        };
        let mut gutter = Gutter::read(from, line, looks);
        let cut = cut(from, looks);
        let last = from.len().saturating_sub(1);
        let cells = from.iter().enumerate().map(|(at, cell)| {
            let look = look(cell);
            let is_line = ring.is_some_and(|is_edge| is_edge || at == 0 || at == last)
                && look.is_frame
                && cell
                    .text
                    .chars()
                    .all(|c| ('\u{2500}'..='\u{259f}').contains(&c));
            Cell {
                text: if is_line || look.is_beyond || at >= cut {
                    String::new()
                } else if let Some(text) = gutter.texts.remove(&at) {
                    text
                } else {
                    cell.text.clone()
                },
                width: match from.get(at + 1) {
                    Some(next) if next.text.is_empty() => Width::Wide,
                    _ => Width::Narrow,
                },
                color: match look.part {
                    Some(Part::Number) if line.is_this && marks_number(theme.current_line) => {
                        theme.ink
                    }
                    _ => {
                        let color = look.color.unwrap_or(theme.ink);
                        // The text goes away before the cut.
                        let left = (cut < from.len()).then(|| cut.saturating_sub(at));
                        match left.filter(|left| *left < FADE) {
                            Some(left) => look::mix(
                                color,
                                theme.surface,
                                (left + 1) as f32 / (FADE + 1) as f32,
                            ),
                            None => color,
                        }
                    }
                },
                background: match look.background {
                    Some(color) if band != Some(color) => color,
                    _ => theme.surface,
                },
                line_color: look.line_color,
                bold: look.is_bold(),
                italic: look.is_italic(),
                faint: false,
                inverse: false,
                invisible: false,
                strikethrough: look.underline.through,
                underline: look.underline.under,
            }
        });
        let text = from.iter().rposition(|cell| !cell.text.trim().is_empty());
        let fold = line.fold.map(|lines| (text.map_or(0, |at| at + 1), lines));
        Row {
            cells: cells.collect(),
            from: from.to_vec(),
            fold,
            line,
            gutter: gutter.drawn,
            band,
            drawn: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Typed, typed};
    use kea_nvim::Value;
    use rune::{Key, KeyEvent};

    #[test]
    fn neovim_gets_the_keys_of_every_layout_in_its_notation() {
        let text = |text: &str| Key::Text(text.to_owned());
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        let altgr = ctrl | Mods::ALT;
        for (key, mods, notation) in [
            (text("a"), Mods::NONE, "a"),
            (text("A"), Mods::SHIFT, "A"),
            (text("?"), Mods::SHIFT, "?"),
            (text("<"), Mods::NONE, "<lt>"),
            (text(" "), Mods::NONE, "<Space>"),
            (text("ü"), Mods::NONE, "ü"),
            (text("Ä"), Mods::SHIFT, "Ä"),
            (text("ß"), Mods::NONE, "ß"),
            // A German keyboard has them there.
            (text("/"), Mods::SHIFT, "/"),
            (text("{"), altgr, "{"),
            (text("|"), altgr, "|"),
            (text("€"), altgr, "€"),
            (Key::Command('w'), ctrl, "<C-w>"),
            (Key::Command('r'), ctrl | Mods::SHIFT, "<C-S-r>"),
            (Key::Escape, Mods::NONE, "<Esc>"),
            (Key::Tab, Mods::SHIFT, "<S-Tab>"),
            (Key::Right, ctrl, "<C-Right>"),
            (Key::Function(5), Mods::NONE, "<F5>"),
        ] {
            let (pane, mut reader) = stream::halves();
            Editor::new(pane).send(match typed(&KeyEvent { key, mods }) {
                Some(Typed::Key(key)) => Did::Key(key),
                Some(Typed::Text(text)) => Did::Text(text),
                other => panic!("{notation}: {other:?}"),
            });
            let heard = reader.heard();
            let [Input::Keys(names)] = &heard[..] else {
                panic!("{heard:?}")
            };
            let keys: String = (names.iter())
                .map(|name| kea_nvim::keys::named(name))
                .collect();
            assert_eq!(keys, notation);
        }
    }

    #[test]
    fn the_footer_has_the_number_of_a_match() {
        assert_eq!(found("/pub      [1/45]  ").as_deref(), Some("1 of 45"));
        assert_eq!(found("?a[0]     W [2/>99]").as_deref(), Some("2 of >99"));
        for no in ["/a[1/b]", "see [1/45]", "/pub", "/tmp/a [1/45]        "] {
            assert_eq!(found(no), None);
        }
    }

    #[test]
    fn a_long_paste_goes_in_pieces_that_make_the_same_text() {
        // The end of a piece would be in the middle of a character.
        let text = "ä€".repeat(PIECE);
        let pieces: Vec<_> = pieces(&text).collect();
        assert!(pieces.iter().all(|piece| piece.len() <= PIECE));
        assert_eq!(pieces.concat(), text);
    }

    #[test]
    fn a_message_shows_and_a_command_only_while_one_types_it() {
        let theme = Theme::default();
        let sheet = |says: &str| {
            let cell = |text: char| screen::Cell {
                text: text.to_string(),
                highlight: 0,
            };
            let from: Vec<_> = says.chars().map(cell).collect();
            let looks = HashMap::from([(
                0,
                Meaning::of(0, &Screen::default(), &theme, ThisLine::Banded),
            )]);
            Sheet {
                grid: 3,
                cols: 80,
                rows: vec![Row::new(&from, Line::default(), None, &looks, &theme)],
            }
        };
        let shows = |says, has_cursor| {
            let mut messages = Messages::of(sheet(says), has_cursor, false);
            messages.sheet().map(|sheet| sheet.text())
        };
        assert_eq!(shows(":w", true).as_deref(), Some(":w"));
        // It ran. Neovim leaves it there until it has a message.
        assert_eq!(shows(":w", false), None);
        assert_eq!(shows("3L written", false).as_deref(), Some("3L written"));
    }

    #[test]
    fn a_message_shows_only_while_its_pane_has_the_keys_and_a_question_always() {
        let theme = Theme::default();
        let shows = Shows {
            theme: &theme,
            cell: (8.0, 20.0),
            has_keys: false,
            is_lit: true,
            composed: "",
            shimmer: crate::sidebar::Shimmer::Still,
            is_calm: false,
        };
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: 600.0,
        };
        let count = |is_question, is_active| {
            let sheet = Sheet {
                grid: 3,
                cols: 80,
                rows: Vec::new(),
            };
            let editor = Editor::new(stream::halves().0);
            editor.drawn.borrow_mut().messages = match is_question {
                true => Messages::Asks(sheet),
                false => Messages::Says(sheet),
            };
            editor.over(None, area, &shows, is_active).len()
        };
        assert_eq!([count(false, true), count(false, false)], [1, 0]);
        assert_eq!([count(true, true), count(true, false)], [1, 1]);
    }

    /// A window of 4 rows with the lines 11 to 14 of a file, with the cursor in this line, and a float on the
    /// whole screen.
    fn screen(line: u64, is_current: bool) -> Screen {
        let event = |name: &str, args: Vec<Value>| Value::Array(vec![name.into(), args.into()]);
        let size = |grid: u64| event("grid_resize", vec![grid.into(), 20.into(), 4.into()]);
        let mut place: Vec<Value> = vec![3.into(), 9.into(), "NW".into(), 1.into()];
        place.extend([0.0, 0.0].map(Value::from));
        place.extend([true.into(), 50.into(), 0.into(), 0.into(), 0.into()]);
        let port = [2, 7, 10, 15, line, 0, 40, 0].map(Value::from);
        let pane = vec![2.into(), is_current.into(), false.into()];
        let mut screen = Screen::default();
        screen.redraw(&[
            size(1),
            size(2),
            size(3),
            event("win_pos", vec![2.into(), 7.into()]),
            event("win_float_pos", place),
            event("win_viewport", port.to_vec()),
            event("kea_pane", pane),
        ]);
        screen
    }

    /// The number and the text of the line with the cursor, in the first row, and the cursor in this column.
    fn with_this_line(col: u64) -> Screen {
        let event = |name: &str, args: Vec<Value>| Value::Array(vec![name.into(), args.into()]);
        let look = |id: u64, name: &str| {
            let item = [("kind", "ui"), ("ui_name", name), ("hi_name", name)];
            let item = item.map(|(key, value)| (key.into(), value.into()));
            let (none, item) = (Value::Map(Vec::new()), Value::Map(item.to_vec()));
            let info = Value::Array(vec![item]);
            event("hl_attr_define", vec![id.into(), none.clone(), none, info])
        };
        let cells = |text: &str, id: u64, count: u64| {
            Value::Array(vec![text.into(), id.into(), count.into()])
        };
        let cells = vec![cells("1", 1, 1), cells(" ", 1, 3), cells("x", 2, 16)];
        let row = vec![2.into(), 0.into(), 0.into(), cells.into(), false.into()];
        let mut screen = screen(10, true);
        screen.redraw(&[
            look(1, "CursorLineNr"),
            look(2, "CursorLine"),
            event("grid_line", row),
            event("grid_cursor_goto", vec![2.into(), 0.into(), col.into()]),
        ]);
        screen
    }

    #[test]
    fn a_cursor_before_the_text_is_not_drawn() {
        for (col, is_there) in [(0, false), (3, false), (4, true)] {
            let mut drawn = Drawn::default();
            drawn.take(&with_this_line(col), &Theme::default(), None);
            assert_eq!(drawn.cursor.is_some(), is_there, "{col}");
        }
    }

    #[test]
    fn a_line_that_slides_out_is_not_the_one_with_the_cursor() {
        let (screen, theme) = (with_this_line(4), Theme::default());
        let mut drawn = Drawn::default();
        drawn.take(&screen, &theme, None);
        let Body::Text(sheet) = &drawn.body else {
            panic!("no text")
        };
        let row = &sheet.rows[0];
        let left = row.left(&drawn.looks, &screen, &theme);
        assert_eq!((row.band, left.band), (Some(theme.selected), None));
        assert_eq!(row.cells[2].color, theme.ink);
        assert_ne!(left.cells[2].color, theme.ink);
    }

    #[test]
    fn while_the_text_moves_the_cursor_stays_on_its_line() {
        let (screen, theme) = (with_this_line(4), Theme::default());
        let mut drawn = Drawn::default();
        drawn.take(&screen, &theme, None);
        let mut down = WheelEvent::default();
        (down.dy, down.precise) = (-30.0, true);
        drawn.moved(&down, 20.0, false, 1.0);
        // The next row came. Neovim keeps its cursor in the first row of its window, so it is one line on.
        assert_eq!(drawn.glide.asks(1.0, 5), 2);
        drawn.scroll(&screen, &theme, &BTreeMap::from([(2, 1)]), true, 1.01);
        drawn.take(&screen, &theme, None);
        let Body::Text(sheet) = &drawn.body else {
            panic!("no text")
        };
        assert_eq!(sheet.rows[0].band, Some(theme.selected));
        let [(row, line)] = &drawn.kept.line[..] else {
            panic!("no line")
        };
        // In the layer, that is above the first row of the grid.
        assert_eq!((*row, line.band), (0, Some(theme.selected)));
        assert_eq!(drawn.glide.around().0, 1);
        let [(0, other)] = &drawn.kept.others[..] else {
            panic!("the row with Neovim's cursor has its band")
        };
        assert_eq!(other.band, None);
    }

    #[test]
    fn only_the_pane_with_the_keys_of_its_neovim_draws_what_floats() {
        for (is_current, count) in [(true, 1), (false, 0)] {
            let mut drawn = Drawn::default();
            drawn.take(&screen(10, is_current), &Theme::default(), None);
            assert_eq!(drawn.floats.len(), count);
        }
    }

    #[test]
    fn the_card_of_messages_never_hides_the_line_with_the_cursor() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: layout::TITLE + ROOM[0] + 4.0 * 20.0 + 10.0,
        };
        let top = |line| {
            let mut drawn = Drawn::default();
            drawn.take(&screen(line, true), &Theme::default(), None);
            message_top(36.0, drawn.lowest.map(|lowest| (area, lowest)), area, 20.0)
        };
        // Of the four rows, it covers the last two.
        let bottom = area.h - MARGIN - 36.0;
        assert_eq!([top(10), top(11)], [bottom; 2]);
        assert_eq!([top(12), top(13)], [layout::TITLE + MARGIN; 2]);
    }

    #[test]
    fn the_place_and_the_keys_at_the_end_of_a_message_are_not_a_part_of_it() {
        let row = |says: &str, place: &str| {
            let row = format!("{says:<62}{place:<18}");
            let cells = row.chars().map(|text| screen::Cell {
                text: text.to_string(),
                highlight: 0,
            });
            let cells: Vec<_> = cells.collect();
            row[..message(&cells)].trim_end().to_owned()
        };
        assert_eq!(row("one", "1,1           All"), "one");
        let with_keys = format!("{:<51}2d", "one");
        assert_eq!(row(&with_keys, "12,1-8        50%"), "one");
        // Without the place of the cursor, the number of a match ends where the keys begin.
        assert_eq!(row("/pub", " [1/6]     "), format!("{:<62} [1/6]", "/pub"));
        let long = "a".repeat(80);
        assert_eq!(row(&long, ""), long);
    }

    #[test]
    fn a_float_stands_where_the_server_says_and_inside_of_the_tab() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: 600.0,
        };
        let own = Rect {
            x: 500.0,
            w: 500.0,
            ..area
        };
        let at = |over, row, col, size, own| {
            let placed = Placed { over, row, col };
            place(placed, size, (0.0, 0.0), own, area, (8.0, 20.0))
        };
        let corner = |place: Option<Rect>| place.map(|place| (place.x, place.y));
        let window = Over::Window(2);
        // One on the pane is below its title. One on the whole screen does not know the pane.
        let place = at(window, 1.0, 2.0, (10, 5), Some(own));
        assert_eq!(corner(place), Some((530.0, 68.0)));
        let place = at(Over::Area, 1.0, 2.0, (10, 5), Some(own));
        assert_eq!(corner(place), Some((30.0, 30.0)));
        // At the edge it moves inside. One that is too large begins at the corner, and is cut at the end.
        let place = at(window, 27.0, 50.0, (20, 5), Some(own));
        assert_eq!(corner(place), Some((840.0, 500.0)));
        let place = at(window, 3.0, 0.0, (200, 50), Some(own));
        assert_eq!(corner(place), Some((0.0, 0.0)));
        // The pane is behind a zoomed one.
        assert_eq!(at(window, 1.0, 1.0, (5, 5), None), None);
        assert!(at(Over::Area, 1.0, 1.0, (5, 5), None).is_some());
    }
}
