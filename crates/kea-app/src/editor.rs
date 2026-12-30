//! One editor as the window shows it: the grid of its pane, what floats over it, and what goes to Neovim.
//! Kea draws all of it in its own look, and Neovim only says what each part means ([`look`]).
//!
//! The grids, floats, and the mouse are adapted from Kea v1 (`src/cells.rs`, see `NOTICE.md`).

pub mod card;
mod code;
pub mod command;
pub mod gutter;
pub mod look;
pub mod markdown;
pub mod menu;
pub mod page;
pub mod stream;
pub mod talk;
mod words;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

use kea_client::look::CurrentLine;
use kea_client::theme::{Behind, mix};
use kea_client::{EditorRoom, MOST_COPIED, PaneId};
use kea_nvim::command::CommandLine;
use kea_nvim::feed::Mouse;
use kea_nvim::hints::{self, Hint};
use kea_nvim::input::Input;
use kea_nvim::screen::{self, Grid, KeysGoTo, Over, Placed, Screen};
use kea_nvim::{Value, field};
use kea_term::{Cell, CursorShape, Rgb, Width};
use rune::text::advance;
use rune::{
    Drag, El, GridRow, Mods, Phase, PointerButton, Shape, Tx, WheelEvent, col, el, grid, icon, text,
};
use tokio::sync::oneshot;

use crate::comment;
use crate::draw::{self, Cursor, Look, floating, rgb};
use crate::files::File;
use crate::footer::Says;
use crate::glide::{Ends, Glide, NOTCH, Step};
use crate::layout::{self, EDGE, LINE, ROOM, Rect};
use crate::links::{self, Hand, Letter};
use crate::machine::On;
use crate::order::Did;
use crate::pane::Contact;
use crate::scrollbar::{Part as Seen, ScrollBar};
use crate::shortcuts::InList;
use crate::terminal::{Shows, unfinished};
use crate::theme::{Theme, in_row};
use crate::window::{Window, cell};
use card::{Pointer, Shown};
use gutter::{Change, Gutter, Line, Part};
use look::{Look as Meaning, ThisLine};
use page::Reading;
use stream::{Asks, Pane};
use talk::{Asked, Heard, Said};
use words::Words;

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
/// And what can follow them shows after this, so that it does not flash with a `gg`. As in Kea v1.
const HINTS: f64 = 0.3;
/// So many cells of a line fade before its cut.
const FADE: usize = 12;

/// The room at the sides of a float that brings no border. Its first and last row meet its lines, as in a list of Kea.
const PAD: f32 = 8.0;
/// So many cells before the name of a file are for its sign, as `files.lua` leaves them free.
const FILE: usize = 3;
/// The room beside the words of a fold.
const CHIP: f32 = 7.0;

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
    /// The question of Neovim in this pane. The window draws it, as it does with the command line.
    pub asked: Option<Asked>,
    /// The notes of Neovim.
    pub said: RefCell<Said>,
    /// What stands at a word. The window draws it.
    card: Option<Shown>,
    /// The menu of a completion. The window draws it too.
    menu: Option<menu::Shown>,
    pointer: Pointer,
    pub links: Hand,
    /// Something was selected at the last key, so a copy after it is of that.
    visual: Option<Visual>,
}

#[derive(Clone, Copy)]
struct Visual {
    /// The row and the column of the cursor, which was at the end of the selection. `None`: it is not in the text
    /// of this pane, or the file is read as a page.
    end: Option<(u16, u16)>,
}

/// The keys of a command that is not whole, such as `2d`. Neovim has each key there for a moment.
#[derive(Default)]
struct Half {
    keys: String,
    /// On the clock of the window.
    since: f64,
    stage: Stage,
}

/// What shows a half-typed command.
#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
enum Stage {
    #[default]
    Nothing,
    /// After [`STAYS`].
    Footer,
    /// After [`HINTS`], also what can follow.
    Hints,
}

impl Half {
    /// Whether it shows something else now, and when that is next.
    fn look(&mut self, keys: &str, has_hints: bool, now: f64) -> (bool, Option<f64>) {
        let before = self.stage;
        if self.keys != keys {
            // One more key of the same command goes on with what shows. The hints come when somebody waits after a key.
            if self.keys.is_empty() || !keys.starts_with(&self.keys) {
                self.stage = Stage::Nothing;
            }
            self.since = now;
            keys.clone_into(&mut self.keys);
        }
        let stays = now - self.since;
        let next;
        (self.stage, next) = if keys.is_empty() {
            (Stage::Nothing, None)
        } else if has_hints && (stays >= HINTS || self.stage == Stage::Hints) {
            (Stage::Hints, None)
        } else if stays >= STAYS || self.stage >= Stage::Footer {
            (Stage::Footer, (stays < HINTS).then_some(self.since + HINTS))
        } else {
            (Stage::Nothing, Some(self.since + STAYS))
        };
        (self.stage != before, next)
    }
}

/// The picture as it was last taken.
#[derive(Default)]
struct Drawn {
    /// Where the text is for the mouse.
    spot: Option<Spot>,
    looks: HashMap<u64, Meaning>,
    body: Body,
    /// From the lowest to the highest. Only the pane that has the keys of its Neovim draws them, so that
    /// each is there once.
    floats: Vec<Float>,
    /// The command line, while one is open. The window draws it.
    command: Option<CommandLine>,
    /// The row that had the cursor when the command line opened. What lies over the pane does not cover it, and stays
    /// where it is, also when the preview of a command moves the text.
    row: Option<usize>,
    foot: Foot,
    hints: Vec<Hint>,
    /// Neovim has a question here now.
    asks: bool,
    cursor: Option<At>,
    keys: Keys,
    mode: Mode,
    /// The line and the column of the cursor, from 1.
    at: Option<(u64, u64)>,
    /// Of the text of the pane.
    glide: Glide<Row>,
    /// What stands in the place of the body, when somebody reads a Markdown file as a page.
    page: Option<Reading>,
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

/// What the footer has of Neovim.
#[derive(Debug, Default, PartialEq)]
struct Foot {
    /// Which match this is, and of how many: `1 of 45`.
    found: Option<String>,
    /// The keys of a command that is not whole.
    keys: String,
    /// The register that the keys go into.
    records: Option<char>,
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
pub enum Mode {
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
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Replace => "REPLACE",
            Mode::Visual => "VISUAL",
            Mode::Select => "SELECT",
            Mode::Command => "COMMAND",
            Mode::Terminal => "TERMINAL",
        }
    }

    pub fn color(self, theme: &Theme) -> Rgb {
        let mode = &theme.mode;
        match self {
            Mode::Normal => mode.normal,
            Mode::Insert => mode.insert,
            Mode::Replace => mode.replace,
            Mode::Visual | Mode::Select => mode.visual,
            Mode::Command => mode.command,
            Mode::Terminal => mode.terminal,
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
    /// Neovim cannot draw before somebody ends what it waits for. `true`: nothing in the window says what that is.
    Waits(bool),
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
    /// Somebody types in the line with the cursor. Its words would jump with each letter.
    types: bool,
}

#[derive(Clone)]
struct Row {
    /// As Neovim gave it.
    from: Vec<screen::Cell>,
    line: Line,
    /// The cells with text of the file.
    says: Range<usize>,
    cells: Vec<Cell>,
    /// What stands before the text.
    gutter: Vec<gutter::Drawn>,
    /// The column after the first line of a closed fold, and how many lines it has.
    fold: Option<(usize, u64)>,
    /// It is a row of a comment, and no text of the file.
    comment: Option<Noted>,
    /// The column where the name of a file begins, and the file.
    file: Option<(usize, File)>,
    /// What is wrong in the line.
    words: Option<Words>,
    /// Behind the whole row, from one edge to the other.
    band: Option<kea_term::Rgb>,
    /// Rune does not shape a row again while it is the same one.
    drawn: Option<(Option<Cursor>, Rc<GridRow>)>,
}

/// A row of a comment.
#[derive(Clone)]
pub struct Noted {
    /// The column where the text of the file begins.
    col: usize,
    pub text: String,
    pub begins: bool,
    pub is_gone: bool,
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
    /// The row and the column. `None`: it is beside the grid.
    fn inside(&self, (x, y): (f32, f32)) -> Option<(u16, u16)> {
        let (col, row) = (
            (x - self.from.0) / self.cell.0,
            (y - self.from.1) / self.cell.1,
        );
        let (cols, rows) = self.size;
        let is_inside = col >= 0.0 && row >= 0.0 && col < cols.into() && row < rows.into();
        is_inside.then_some((row as u16, col as u16))
    }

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
            asked: None,
            said: RefCell::default(),
            card: None,
            visual: None,
            menu: None,
            pointer: Pointer::default(),
            links: Hand::default(),
        }
    }

    /// Whether the footer or the text changed, and when that is next.
    /// `has_hints`: the key hints show, and the notes give way.
    pub fn look(&mut self, has_hints: bool, now: f64) -> (bool, Option<f64>) {
        let Step {
            changed: landed,
            next: moves,
        } = match &mut self.drawn.get_mut().page {
            Some(page) => page.step(now),
            None => self.glide(now),
        };
        let points = self.points(now);
        let drawn = self.drawn.get_mut();
        let keys = &drawn.foot.keys;
        let (changed, next) = self.half.look(keys, !drawn.hints.is_empty(), now);
        let covers = drawn.command.as_ref().is_some_and(command::is_in_panel);
        let is_covered = covers || has_hints || self.asked.is_some();
        let (closed, closes) = self.said.get_mut().look(is_covered, now);
        // The last match of `:s///c` has its answer, and nothing more came.
        let ends = self.asked.as_ref().and_then(Asked::until);
        let is_over = !drawn.asks && ends.is_some_and(|ends| now >= ends);
        if is_over {
            self.asked = None;
        }
        let ends = ends.filter(|_| !drawn.asks && !is_over);
        (
            changed || landed || closed || is_over,
            next.into_iter()
                .chain(moves)
                .chain(closes)
                .chain(ends)
                .chain(points)
                .reduce(f64::min),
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
            drawn.take(screen, theme);
            let page = drawn.page.take();
            drawn.page =
                (screen.page()).map(|(window, new)| Reading::take(page, window, new, theme));
            let question = screen.question().filter(|_| screen.pane().is_current);
            let is_replace = matches!(&question, Some(question) if talk::is_replace(question));
            let row = match is_replace {
                true => screen.match_row(),
                false => drawn.row,
            };
            self.asked = Asked::next(self.asked.take(), question, row, now);
            self.said.get_mut().take(screen.notes().clone(), now);
            // It stands at a word of the grid.
            let card = screen.card().filter(|_| screen.page().is_none());
            if card.as_ref() != self.card.as_ref().map(|shown| &shown.card) {
                let before = self.card.take();
                self.card = card.map(|card| Shown::new(card, before));
            }
            let offers = screen.menu();
            if offers.as_ref() != self.menu.as_ref().map(|shown| &shown.menu) {
                let before = self.menu.take();
                self.menu = offers.map(|offers| menu::Shown::new(offers, before));
            }
            if self.card.is_none() && self.pointer == Pointer::OnCard {
                self.pointer = Pointer::Away;
            }
        }
        Some((shown.contact.clone(), shown.trouble.take()))
    }

    /// The look is another one, so the picture is taken again and nothing of the old one stays.
    pub fn renew(&mut self) {
        let drawn = self.drawn.get_mut();
        drawn.glide.land();
        drawn.body = Body::Nothing;
        if let Some(page) = &mut drawn.page {
            page.renew();
        }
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
        let has_command = self.drawn.borrow().command.is_some() || self.asked.is_some();
        Shows {
            has_keys: shows.has_keys && !has_command,
            composed: if has_command { "" } else { shows.composed },
            ..*shows
        }
    }

    pub fn blinks(&mut self) -> bool {
        let drawn = self.drawn.get_mut();
        drawn.cursor.is_some() || drawn.command.is_some() || self.asked.is_some()
    }

    /// For the footer.
    pub fn says(&self) -> Option<Vec<Says>> {
        let drawn = self.drawn.borrow();
        let at = match drawn.glide.rests() {
            true => drawn.at,
            false => drawn.kept.at,
        };
        let (row, col) = at?;
        let place = format!("{row}:{col}");
        let Foot { found, records, .. } = &drawn.foot;
        if drawn.keys == Keys::Other {
            return Some(vec![Says::Words(place)]);
        }
        let said = self.said.borrow();
        let before = [
            said.progress().map(str::to_owned),
            records.map(|register| format!("Recording @{register}")),
            found.clone(),
            (self.half.stage >= Stage::Footer).then(|| self.half.keys.clone()),
        ];
        let word = match (&drawn.page, drawn.mode) {
            (Some(_), Mode::Normal) => "PAGE",
            (_, mode) => mode.word(),
        };
        let mut says: Vec<_> = before.into_iter().flatten().map(Says::Words).collect();
        says.extend([Says::Mode(drawn.mode, word), Says::Words(place)]);
        Some(says)
    }

    /// What can follow the keys of a command that is not whole, once somebody waits in it.
    pub fn hints(&self) -> Vec<Hint> {
        match self.half.stage {
            Stage::Hints => self.drawn.borrow().hints.clone(),
            Stage::Nothing | Stage::Footer => Vec::new(),
        }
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

    /// `None`: nothing was selected at the last key. Or where the selection ended, from the corner of the pane.
    pub fn selected(&self, (w, h): (f32, f32)) -> Option<Option<(f32, f32)>> {
        let end = self.visual?.end;
        Some(end.map(|(row, col)| (ROOM[3] + f32::from(col) * w, ROOM[0] + f32::from(row) * h)))
    }

    /// Copies what is selected.
    pub fn copy(&mut self, now: f64) {
        let drawn = self.drawn.get_mut();
        if drawn.mode == Mode::Visual && drawn.keys != Keys::Other {
            self.send(Did::Text("\"+y".to_owned()), None, now);
        }
    }

    /// The pane and the tab have this room.
    pub fn fit(&mut self, room: EditorRoom) {
        if self.room != Some(room) {
            self.room = Some(room);
            self.pane.resize(room);
        }
    }

    /// Sends what somebody typed. `does`: what the key does in a list.
    pub fn send(&mut self, did: Did, does: Option<InList>, now: f64) {
        if let Some(asked) = &mut self.asked {
            let heard = asked.hears(&did, does, now);
            if heard != Heard::Passes {
                return self.answer(heard);
            }
        }
        let mut shown = self.pane.shown();
        shown.is_new |= shown.trouble.take().is_some() | self.said.get_mut().typed();
        drop(shown);
        self.stop();
        let drawn = self.drawn.get_mut();
        self.visual = (drawn.mode == Mode::Visual).then(|| {
            let cursor = match (&drawn.body, &drawn.page) {
                (Body::Text(sheet), None) => drawn.cursor.filter(|c| c.grid == sheet.grid),
                _ => None,
            };
            Visual {
                end: cursor.map(|c| (c.row, c.col)),
            }
        });
        // It says nothing before the mouse moves again.
        if self.pointer != Pointer::OnCard {
            self.pointer = Pointer::Away;
        }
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

    /// What a key does in the card that somebody entered. `line`: how far one step scrolls.
    pub fn in_card(&mut self, does: Option<InList>, line: f32) -> Option<(String, card::Heard)> {
        let card = self.card.as_mut().filter(|_| self.asked.is_none())?;
        Some((card.key(), card.hears(does, line)))
    }

    /// Opens the card with all that is wrong in the line of this row.
    pub fn open_faults(&mut self, row: u16) {
        // Neovim would take it as an answer.
        if self.asked.is_none() {
            self.stop();
            self.pane.send(Input::Faults(row));
        }
    }

    /// Does what the card with this number offers.
    pub fn take_fix(&self, card: Option<u64>, fix: usize) {
        if let Some(card) = card.or(self.card.as_ref().map(|shown| shown.card.number)) {
            self.pane.send(Input::Fix { card, fix });
        }
    }

    /// Takes a row of the menu, from 0.
    pub fn choose(&self, nth: usize, text: String) {
        self.pane.send(Input::Choose { nth, text });
    }

    pub fn turn_menu(&mut self, rows: f32) {
        self.menu.iter_mut().for_each(|menu| menu.turn(rows));
    }

    /// The grid of the pane, and not of what floats over it.
    pub fn is_own(&self, spot: Spot) -> bool {
        self.own() == Some(spot.grid)
    }

    /// The mouse is here over the text, or nowhere, or a button is down.
    pub fn point(&mut self, at: Option<(Spot, (f32, f32))>, now: f64) -> Option<f64> {
        // A page has no cells.
        let at = at.filter(|_| self.drawn.get_mut().page.is_none());
        let cell = at.and_then(|(spot, at)| spot.inside(at));
        let card = self.card.as_ref().map(|shown| &shown.card);
        self.pointer = self.pointer.moves(cell, card, now);
        self.pointer.next()
    }

    pub fn hover_card(&mut self, is_there: bool, now: f64) -> Option<f64> {
        self.pointer = self.pointer.on_card(is_there, now);
        self.pointer.next()
    }

    /// Tells Neovim when the mouse rests, and when it left the card.
    fn points(&mut self, now: f64) -> Option<f64> {
        let (tells, next) = self.pointer.look(now);
        if let Some(tells) = tells {
            self.pane.send(tells);
        }
        next
    }

    /// The menu of a completion, and the card at a word or a call. `own`: the place of the pane in the window.
    pub fn cards(&self, id: On<PaneId>, own: Rect, window: (f32, f32), shows: &Shows) -> Vec<El> {
        let menu = self.menu.as_ref().map(|shown| {
            let (top, bottom) = Self::band(own, shown.menu.row, shows);
            let x = own.x + ROOM[3] + shown.menu.col as f32 * shows.cell.0;
            let word = Rect {
                x,
                y: top,
                w: 0.0,
                h: bottom - top,
            };
            shown.view(id, word, window, shows)
        });
        let (menu, views) = menu.map_or((None, Vec::new()), |(place, views)| (Some(place), views));
        let card = self.card(id, own, menu, window, shows);
        card.into_iter().chain(views).collect()
    }

    fn card(
        &self,
        id: On<PaneId>,
        own: Rect,
        menu: Option<Rect>,
        window: (f32, f32),
        shows: &Shows,
    ) -> Option<El> {
        let shown = self.card.as_ref()?;
        let (from, to) = shown.card.cols;
        let (first, last) = shown.card.rows;
        let (top, _) = Self::band(own, first, shows);
        let (_, bottom) = Self::band(own, last, shows);
        let word = Rect {
            x: own.x + ROOM[3] + from as f32 * shows.cell.0,
            y: top,
            w: (to + 1).saturating_sub(from) as f32 * shows.cell.0,
            h: bottom - top,
        };
        Some(shown.view(
            id,
            word,
            menu,
            window,
            self.links.base.as_ref(),
            shows.theme,
        ))
    }

    /// Somebody clicked this choice of the question.
    pub fn pick(&mut self, at: usize, now: f64) {
        if let Some(asked) = &mut self.asked {
            let heard = asked.picks(at, now);
            self.answer(heard);
        }
    }

    fn answer(&self, heard: Heard) {
        if let (Heard::Answers(choice), Some(asked)) = (heard, &self.asked) {
            self.pane.send(Input::Answer {
                question: asked.question.number,
                choice,
            });
        }
    }

    /// Shows all messages, as a list.
    pub fn show_messages(&mut self) {
        self.said.get_mut().close();
        self.pane.send(Input::Messages);
    }

    /// The top and the bottom of a row of the pane, which is here.
    fn band(own: Rect, row: usize, shows: &Shows) -> (f32, f32) {
        let height = shows.cell.1;
        let top = own.y + layout::TITLE + ROOM[0] + shows.rest + row as f32 * height;
        (top, top + height)
    }

    /// Where the lines are that are selected, or the one with the cursor. Only what one sees counts.
    pub fn target(&self, own: Rect, shows: &Shows) -> Option<Rect> {
        let mut drawn = self.drawn.borrow_mut();
        if let Some(page) = &mut drawn.page {
            let lines = page.target();
            return Some(Rect {
                x: own.x + lines.x,
                y: own.y + layout::TITLE + lines.y,
                ..lines
            });
        }
        let Body::Text(sheet) = &drawn.body else {
            return None;
        };
        let selected = Some(shows.theme.behind(Behind::Selection));
        let is_selected = |row: &Row| {
            (row.from.iter()).any(|cell| drawn.looks[&cell.highlight].background == selected)
        };
        let find = |is: &dyn Fn(&Row) -> bool| {
            let first = sheet.rows.iter().position(is)?;
            Some((first, sheet.rows.iter().rposition(is)?))
        };
        let own_row = |row: &Row| row.line.is_this && row.comment.is_none();
        let (first, last) = find(&is_selected).or_else(|| find(&own_row))?;
        let cells = sheet.rows[first].from.iter();
        let before = cells.take_while(|cell| Part::is_before(drawn.looks[&cell.highlight].part));
        let x = own.x + ROOM[3] + before.count() as f32 * shows.cell.0;
        let y = Self::band(own, first, shows).0;
        Some(Rect {
            x,
            y,
            w: own.x + own.w - ROOM[1] - x,
            h: Self::band(own, last, shows).1 - y,
        })
    }

    /// The line of the file with the cursor, and the page when it shows one.
    pub fn line(&self) -> Option<u64> {
        let drawn = self.drawn.borrow();
        match &drawn.page {
            Some(page) => Some(page.line()),
            None => drawn.at.map(|(line, _)| line),
        }
    }

    /// The text of the line with the cursor, as one sees it.
    pub fn under(&self) -> String {
        let drawn = self.drawn.borrow();
        if let Some(page) = &drawn.page {
            return page.under().to_owned();
        }
        let Body::Text(sheet) = &drawn.body else {
            return String::new();
        };
        let own = (sheet.rows.iter()).filter(|row| row.line.is_this && row.comment.is_none());
        let cells = own.flat_map(|row| &row.from);
        let cells = cells.filter(|cell| !Part::is_before(drawn.looks[&cell.highlight].part));
        cells
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .trim()
            .to_owned()
    }

    pub fn selects(&self) -> bool {
        matches!(self.drawn.borrow().mode, Mode::Visual | Mode::Select)
    }

    /// The same for the row that the command line or the question must not cover.
    pub fn sees(&self, own: Rect, shows: &Shows) -> Option<(f32, f32)> {
        let row = match &self.asked {
            Some(asked) => asked.row,
            None => self.drawn.borrow().row,
        };
        Some(Self::band(own, row?, shows))
    }

    /// The notes, inside a pane of this size. `who`: its name. `below`: the height of what the pane says about itself.
    pub fn notes(
        &self,
        id: On<PaneId>,
        who: &str,
        (w, h): (f32, f32),
        below: f32,
        shows: &Shows,
    ) -> Option<El> {
        let drawn = self.drawn.borrow();
        if self.asked.is_some() || drawn.command.as_ref().is_some_and(command::is_in_panel) {
            return None;
        }
        let here = Rect::default();
        let line = drawn.row.map(|row| Rect {
            y: Self::band(here, row, shows).0,
            w,
            h: shows.cell.1,
            ..here
        });
        let mut said = self.said.borrow_mut();
        said.view(Some(id), who, (w, h - below), line, shows.theme)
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
        let is_own = self.own() == Some(spot.grid);
        if let Some(page) = &mut self.drawn.get_mut().page
            && is_own
        {
            if is_there && button == PointerButton::Primary {
                page.press(drag);
            }
            return;
        }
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
        let is_own = self.own() == Some(spot.grid);
        if let Some(page) = &mut self.drawn.get_mut().page
            && is_own
        {
            return page.wheel(event, is_calm, now);
        }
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
        if let Some(page) = &mut self.drawn.get_mut().page {
            return page.stop();
        }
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

    /// The link under the mouse, while its key is held. Not in a page, whose texts have their own.
    pub fn link(&self) -> Option<links::Shown> {
        let (base, at) = self.links.looks()?;
        let drawn = self.drawn.borrow();
        let Body::Text(sheet) = &drawn.body else {
            return None;
        };
        if drawn.page.is_some() || !drawn.glide.rests() {
            return None;
        }
        let (row, col) = drawn.spot?.inside(at)?;
        let (row, col) = (usize::from(row), usize::from(col));
        if !sheet.rows.get(row)?.says.contains(&col) {
            return None;
        }
        let goes_on = |row: &Row| row.line.goes_on;
        let first = row
            - sheet.rows[..=row]
                .iter()
                .rev()
                .take_while(|row| goes_on(row))
                .count();
        let after = sheet.rows[row + 1..].iter().take_while(|row| goes_on(row));
        let last = row + after.count();
        let line: Vec<_> = (first..=last)
            .flat_map(|at| {
                let row = &sheet.rows[at];
                let cells = row.says.clone().map(|col| (col, &row.from[col].text));
                // The second half of a wide character has no text.
                let cells = cells.filter(|(_, text)| !text.is_empty());
                cells.map(move |(col, text)| Letter {
                    row: at as i64,
                    col: col as u16,
                    text: text.clone(),
                })
            })
            .collect();
        let is_it = |letter: &Letter| letter.row == row as i64 && usize::from(letter.col) <= col;
        let link = links::Shown::find(&line, line.iter().rposition(is_it)?, base);
        link.filter(links::Shown::is_in_editors)
    }

    /// The text of the pane, and its grid for the mouse.
    pub fn view(&self, shows: &Shows) -> (El, Option<Spot>) {
        let shows = &self.beside_command(shows);
        let link = self.link();
        let theme = shows.theme;
        let drawn = &mut *self.drawn.borrow_mut();
        if let (Some(page), Body::Text(sheet)) = (&mut drawn.page, &drawn.body) {
            let (w, h) = shows.cell;
            let [top, right, bottom, left] = ROOM;
            let width = f32::from(sheet.cols) * w + left + right;
            // It scrolls by points, so it has the whole height.
            let height = sheet.rows.len() as f32 * h + top + shows.rest + bottom;
            let (view, tells) = page.view((width, height), self.links.base.as_ref(), shows);
            for input in tells {
                self.pane.send(input);
            }
            return (view, Some(sheet.spot((left, top), shows.cell)));
        }
        let Drawn {
            body,
            cursor,
            glide,
            bar,
            kept,
            spot: shown_at,
            ..
        } = drawn;
        let all = el().w_full().h_full();
        let sheet = match body {
            Body::Nothing => return (all, None),
            Body::Waits(says) => {
                let line = |says: String, color| text(says).font(theme.font).color(rgb(color));
                let why = "There is no picture yet. Neovim waits for a key.".to_owned();
                // The window draws a question and a command line.
                let hint = "Esc or Enter mostly ends that.".to_owned();
                let hint = says.then(|| line(hint, theme.quiet).mt(8.0));
                let lines = col().items_center().px(EDGE).child(line(why, theme.ink));
                let lines = lines.children(hint);
                return (all.center().child(lines), None);
            }
            Body::Text(sheet) => sheet,
        };
        let (left, top) = (ROOM[3], ROOM[0] + shows.rest);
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
        let layer = layer.children(sheet.view((left, 0.0), theme.surface, *cursor, shows, slid));
        let text = el()
            .absolute(0.0, top)
            .w_full()
            .h(height)
            .clip_y()
            .child(layer);
        let bar = bar.view(top, shows.is_calm, theme);
        *shown_at = Some(spot);
        let link = link.map(|link| link.view(shows.cell, (left, top), theme));
        (
            all.child(text)
                .children(link.into_iter().flatten())
                .child(bar),
            Some(spot),
        )
    }

    /// What is over the panes, from the lowest to the highest, each with its grid. `own`: where the pane is, when it
    /// shows. `area`: that of the tab, which it is all placed in.
    pub fn over(&self, own: Option<Rect>, area: Rect, shows: &Shows) -> Vec<(El, u64, Spot)> {
        let shows = &self.beside_command(shows);
        // From where the rows of the pane are.
        let own = own.map(|own| Rect {
            x: own.x - area.x,
            y: own.y - area.y + shows.rest,
            ..own
        });
        let area = Rect {
            x: 0.0,
            y: 0.0,
            ..area
        };
        let mut drawn = self.drawn.borrow_mut();
        let Drawn { floats, cursor, .. } = &mut *drawn;
        let theme = shows.theme;
        let mut over = Vec::new();
        for float in floats {
            let pad = (if float.has_ring { 0.0 } else { PAD }, 0.0);
            let size = (float.sheet.cols, float.sheet.rows.len() as u16);
            let Some(place) = place(float.placed, size, pad, own, area, shows.cell) else {
                continue;
            };
            // The line is around it, so that a chosen row does not cover it.
            let card = el()
                .absolute(place.x - LINE, place.y - LINE)
                .size(place.w + 2.0 * LINE, place.h + 2.0 * LINE)
                .padding(LINE);
            let sheet = el().w_full().h_full().clip_corners([0.0; 4]);
            let sheet = sheet.children(float.sheet.view(
                pad,
                theme.floats,
                *cursor,
                shows,
                Slid::default(),
            ));
            let view = floating(card.child(sheet), theme);
            let from = (pad.0 + LINE, pad.1 + LINE);
            over.push((view, float.sheet.grid, float.sheet.spot(from, shows.cell)));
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

    fn take(&mut self, screen: &Screen, theme: &Theme) {
        let pane = screen.pane();
        let own = pane.grid.and_then(|id| Some((id, screen.grid(id)?)));
        let floats = match pane.is_current {
            true => screen.floats(),
            false => Vec::new(),
        };
        let floats: Vec<_> = (floats.into_iter())
            .filter_map(|(id, _)| Some((id, screen.placed(id)?, screen.grid(id)?)))
            .collect();
        let mode = Mode::of(screen.mode());
        let selects = pane.is_current && matches!(mode, Mode::Visual | Mode::Select);
        let this = if selects {
            ThisLine::Numbered
        } else {
            ThisLine::Banded
        };
        // The same number can mean something else now, such as after another colour scheme.
        let grids =
            (own.iter().map(|(_, grid)| *grid)).chain(floats.iter().map(|(.., grid)| *grid));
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
        self.cursor = cursor(screen, &self.looks);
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
            Some((id, grid)) => Body::Text(Sheet {
                types: pane.is_current && matches!(mode, Mode::Insert | Mode::Replace),
                ..sheet(id, grid, grid.rows().len(), false)
            }),
            None if pane.waits => {
                Body::Waits(screen.question().is_none() && screen.command_line().is_none())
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
        self.command = screen.command_line().filter(|_| pane.is_current);
        self.asks = pane.is_current && screen.question().is_some();
        if self.command.is_none() && !self.asks {
            let own = self.cursor.filter(|at| Some(at.grid) == pane.grid);
            self.row = own.map(|at| at.row.into()).or(self.row);
        }
        let foot = screen.foot();
        // With a selection, Neovim has its size there, and the `:` of a command line that one sees anyway.
        let is_size = |b: u8| b.is_ascii_digit() || b == b'x' || b == b'-';
        // Neovim leaves the `:` there when a command waits for a key.
        let is_seen = foot.keys == ":"
            || self.command.is_some()
            || self.asks
            || selects && foot.keys.bytes().all(is_size);
        self.foot = Foot {
            records: pane.records,
            found: (foot.found.as_ref()).map(|(this, all)| {
                // `W`: the search began again at the other end.
                format!("{} of {all}", this.trim_start_matches(['W', ' ']))
            }),
            keys: match is_seen {
                true => String::new(),
                false => hints::as_shown(&foot.keys),
            },
        };
        self.hints = screen.hints();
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
        self.keys = match pane.is_current {
            true if self.asks => Keys::To(KeysGoTo::CommandLine),
            true => Keys::To(screen.keys_go_to()),
            false => Keys::Other,
        };
        self.mode = if self.asks { Mode::Command } else { mode };
        let place = pane.grid.and_then(|grid| screen.viewport(grid));
        let place = |at: usize| place?.get(at)?.as_u64();
        self.at = place(4).zip(place(5)).map(|(row, col)| (row + 1, col + 1));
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
    let screen::Cursor { grid, row, col } = screen.cursor();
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
            types: false,
        }
    }

    fn spot(&self, from: (f32, f32), cell: (f32, f32)) -> Spot {
        Spot {
            grid: self.grid,
            size: (self.cols, self.rows.len() as u16),
            from,
            cell,
        }
    }

    /// `ground`: what the rows stand on.
    fn view(
        &mut self,
        (x, y): (f32, f32),
        ground: Rgb,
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
            // Its colours are readable already.
            on_named: None,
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
            let band = el().absolute(0.0, top).w_full().h(h);
            Some(band.fill(rgb(row.band?)))
        });
        let mut all: Vec<El> = bands.collect();
        let folds = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let (col, lines) = row.fold?;
            let says = match lines {
                1 => "1 line".to_owned(),
                lines => format!("{lines} lines"),
            };
            let font = in_row(theme.font, h);
            let width = advance(&says, font) + 2.0 * CHIP;
            let free = 1.5 * w;
            let wanted = col as f32 * w + free;
            let left = wanted.min(f32::from(self.cols) * w - width);
            let behind = row.band.unwrap_or(ground);
            let says = text(says).font(font).color(rgb(theme.quiet));
            // The font has more room above its letters than below them.
            let chip = el().center().pb(1.0);
            let chip = chip.fill(rgb(mix(theme.ink, behind, 0.1)));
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
        let noted = rows.iter().enumerate().filter_map(|(at, row)| {
            let noted = row.comment.as_ref()?;
            let next = rows.get(at + 1).and_then(|row| row.comment.as_ref());
            let ends = next.is_none_or(|next| next.begins);
            let left = noted.col as f32 * w;
            let place = (x + left, y + at as f32 * h);
            let width = f32::from(self.cols) * w - left;
            Some(comment::row_of(noted, ends, place, (width, h), theme))
        });
        let noted: Vec<El> = noted.collect();
        let files = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let (col, file) = row.file?;
            let size = 16.0_f32.min(h);
            let place = el().absolute(
                (x + (col as f32 - 1.0) * w - size).round(),
                (y + f32::from(at) * h + (h - size) / 2.0).round(),
            );
            Some(place.size(size, size).child(icon(file.icon(), size)))
        });
        let files: Vec<El> = files.collect();
        // A click on what says a fault opens its card.
        let opens = |area: El, at: u16| match (shows.pane, at.checked_sub(from as u16)) {
            (Some(pane), Some(row)) => area
                .role("button")
                .label("What is wrong in this line")
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut Window, tx: &mut Tx| s.open_faults(pane, row, tx)),
            _ => area,
        };
        let signs = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let col = row.gutter.iter().find_map(gutter::Drawn::fault)?;
            let place = el().absolute(x + col as f32 * w, y + f32::from(at) * h);
            Some(opens(place.size(2.0 * w, h).key(format!("sign-{at}")), at))
        });
        let signs: Vec<El> = signs.collect();
        let words = (rows.iter().zip(0u16..)).filter_map(|(row, at)| {
            let words = row.words.as_ref()?;
            let is_typed = self.types && row.line.is_this;
            let place = (x, y + f32::from(at) * h);
            let view = (!is_typed).then(|| words.view(place, self.cols, (w, h), theme))??;
            Some(opens(view.key(format!("words-{at}")), at))
        });
        let words: Vec<El> = words.collect();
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
        all.extend(words);
        all.extend(signs);
        all.extend(noted);
        all.extend(files);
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
        goes_on: at != first,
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
        let is_comment = |cell: &screen::Cell| match look(cell).part {
            Some(Part::Comment { begins, is_gone }) => Some((begins, is_gone)),
            _ => None,
        };
        let comment = from.iter().position(|cell| is_comment(cell).is_some());
        let comment = comment.map(|col| {
            let (begins, is_gone) = is_comment(&from[col]).unwrap_or_default();
            let text = from[col + usize::from(begins)..].iter();
            let text: String = text.map(|cell| cell.text.as_str()).collect();
            Noted {
                col,
                text: text.trim_end().to_owned(),
                begins,
                is_gone,
            }
        });
        if let Some(comment) = comment {
            return Row {
                cells: Vec::new(),
                from: from.to_vec(),
                says: 0..0,
                fold: None,
                file: None,
                words: None,
                comment: Some(comment),
                line,
                gutter: Vec::new(),
                band: None,
                drawn: None,
            };
        }
        let mut gutter = Gutter::read(from, line, looks);
        let cut = cut(from, looks);
        let words = Words::read(from, looks, band, theme);
        let ends = words.as_ref().map_or(from.len(), |words| words.col);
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
                text: if is_line || look.is_beyond || at >= cut.min(ends) {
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
                            Some(left) => {
                                mix(color, theme.surface, (left + 1) as f32 / (FADE + 1) as f32)
                            }
                            None => color,
                        }
                    }
                },
                background: match look.background {
                    Some(color) if band != Some(color) => color,
                    _ if look.part == Some(Part::Hint) => {
                        mix(theme.ink, band.unwrap_or(theme.surface), 0.06)
                    }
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
        let text = from[..ends]
            .iter()
            .rposition(|cell| !cell.text.trim().is_empty());
        let fold = line.fold.map(|lines| (text.map_or(0, |at| at + 1), lines));
        // Not where the name goes out of view at the left, and the room with it.
        let file = from.iter().enumerate().find_map(|(at, cell)| {
            let room = from.get(at.checked_sub(FILE)?..at)?;
            let is_free = room.iter().all(|cell| cell.text == " ");
            Some((at, look(cell).file.filter(|_| is_free)?))
        });
        let is_text =
            |cell: &screen::Cell| !matches!(look(cell).part, Some(Part::Number | Part::Sign));
        let begins = from.iter().position(is_text).unwrap_or(from.len());
        Row {
            cells: cells.collect(),
            from: from.to_vec(),
            says: begins..ends.max(begins),
            fold,
            comment: None,
            file,
            words,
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
    fn hints_come_only_when_somebody_waits_after_a_key() {
        let mut half = Half::default();
        // `ci"` with a rest after the `c`, and each next key sooner than the hints.
        let typed = [("c", false, 0.0), ("c", false, 1.0), ("ci", true, 1.0)];
        for (keys, has_hints, now) in [&typed[..], &[("ci", true, 1.2), ("", false, 1.25)]].concat()
        {
            half.look(keys, has_hints, now);
            assert!(half.stage != Stage::Hints, "{keys} at {now}");
        }
        assert_eq!(half.look("g", true, 2.0), (false, Some(2.0 + STAYS)));
        assert_eq!(half.look("g", true, 2.31), (true, None));
        // The next key of the command changes the list, and does not close it.
        half.look("gr", true, 2.4);
        assert!(half.stage == Stage::Hints);
        assert_eq!(half.look("", false, 2.5), (true, None));
    }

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
            let did = match typed(&KeyEvent { key, mods }) {
                Some(Typed::Key(key)) => Did::Key(key),
                Some(Typed::Text(text)) => Did::Text(text),
                other => panic!("{notation}: {other:?}"),
            };
            Editor::new(pane).send(did, None, 0.0);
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
    fn a_long_paste_goes_in_pieces_that_make_the_same_text() {
        // The end of a piece would be in the middle of a character.
        let text = "ä€".repeat(PIECE);
        let pieces: Vec<_> = pieces(&text).collect();
        assert!(pieces.iter().all(|piece| piece.len() <= PIECE));
        assert_eq!(pieces.concat(), text);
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

    /// `files.lua` leaves the room and says the name.
    #[test]
    fn a_file_has_its_sign_only_where_there_is_room_for_it() {
        let at = |room: u64| {
            let mut screen = with_this_line(0);
            let event = |name: &str, args: Vec<Value>| Value::Array(vec![name.into(), args.into()]);
            let url = Value::Map(vec![("url".into(), "kea-file:src/cart.rs".into())]);
            let none = Value::Map(Vec::new());
            let mark = vec![3.into(), url, none, Value::Array(Vec::new())];
            let cells = [(" ", 0, room), ("c", 3, 1), ("a", 0, 19 - room)];
            let cells = cells.map(|(text, id, count): (&str, u64, u64)| {
                Value::Array(vec![text.into(), id.into(), count.into()])
            });
            let cells = Value::Array(cells.to_vec());
            let row = vec![2.into(), 0.into(), 0.into(), cells, false.into()];
            screen.redraw(&[event("hl_attr_define", mark), event("grid_line", row)]);
            let mut drawn = Drawn::default();
            drawn.take(&screen, &Theme::default());
            match &drawn.body {
                Body::Text(sheet) => sheet.rows[0].file,
                _ => None,
            }
        };
        assert_eq!(at(5), Some((5, File::of("main.rs"))));
        // The start of the line is out of view.
        assert_eq!(at(1), None);
    }

    #[test]
    fn a_cursor_before_the_text_is_not_drawn() {
        for (col, is_there) in [(0, false), (3, false), (4, true)] {
            let mut drawn = Drawn::default();
            drawn.take(&with_this_line(col), &Theme::default());
            assert_eq!(drawn.cursor.is_some(), is_there, "{col}");
        }
    }

    #[test]
    fn a_line_that_slides_out_is_not_the_one_with_the_cursor() {
        let (screen, theme) = (with_this_line(4), Theme::default());
        let mut drawn = Drawn::default();
        drawn.take(&screen, &theme);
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
        drawn.take(&screen, &theme);
        let mut down = WheelEvent::default();
        (down.dy, down.precise) = (-30.0, true);
        drawn.moved(&down, 20.0, false, 1.0);
        // The next row came. Neovim keeps its cursor in the first row of its window, so it is one line on.
        assert_eq!(drawn.glide.asks(1.0, 5), 2);
        drawn.scroll(&screen, &theme, &BTreeMap::from([(2, 1)]), true, 1.01);
        drawn.take(&screen, &theme);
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
            drawn.take(&screen(10, is_current), &Theme::default());
            assert_eq!(drawn.floats.len(), count);
        }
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
        assert_eq!(corner(place), Some((520.0, 30.0 + layout::TITLE)));
        let place = at(Over::Area, 1.0, 2.0, (10, 5), Some(own));
        assert_eq!(corner(place), Some((20.0, 30.0)));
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
