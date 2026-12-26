//! What Neovim draws, as grids: `:help ui-linegrid` and `:help ui-multigrid`. Adapted from Kea v1
//! (`src/cells.rs`, see `NOTICE.md`), without colours and panes.
//!
//! The server reads Neovim's own events with this, and a client those of a stream: they are the same
//! events ([`crate::view`]), and some that only Kea has: `kea_pane` ([`Pane`]), `kea_folds` ([`FOLDS`]), `kea_command`
//! ([`CommandLine`]), and those of [`crate::talk`].

use std::collections::{BTreeMap, BTreeSet};

use rmpv::Value;

use crate::card::{CARD, Card};
use crate::command::{Command, CommandLine, Kind};
use crate::field;
use crate::hints::{HINTS, Hint, Hints, KEYS};
use crate::menu::{MENU, Menu, Offers};
use crate::page::{PAGE, Page};
use crate::talk::{Foot, Level, Note, Notes, Piece, Question, Talk};

/// The most columns and rows of a grid, as for a pane. A plugin can ask for a window of any size,
/// and what is beyond this has no cells: they would take all the memory of the server.
const MOST: (usize, usize) = (1000, 500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// Empty for the right half of a wide character.
    pub text: String,
    /// The ID of its highlight. 0: none.
    pub highlight: u64,
}

impl Cell {
    fn blank() -> Cell {
        Cell {
            text: " ".to_owned(),
            highlight: 0,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Grid {
    cols: usize,
    cells: Vec<Vec<Cell>>,
}

/// The rows of the messages, for a client that does not draw them ([`Rows`]). They cover the whole screen from `row` on.
#[derive(Debug, Clone, PartialEq)]
pub struct Messages {
    pub grid: u64,
    pub row: usize,
}

/// The place of the cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub grid: u64,
    pub row: usize,
    pub col: usize,
}

/// What a grid is for.
#[derive(Debug, Clone, PartialEq)]
enum Place {
    /// A window of the layout.
    Window {
        window: u64,
        args: Vec<Value>,
    },
    Float {
        float: Float,
        args: Vec<Value>,
    },
    /// A window that is not drawn now.
    Hidden {
        window: u64,
    },
}

/// A window over the others, or the menu of a completion, which has the window 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Float {
    pub window: u64,
    /// The corner of it that stands at `row` and `col` of the grid `to`, such as `NW`.
    pub anchor: String,
    pub to: u64,
    pub row: f64,
    pub col: f64,
    /// Whether it takes the mouse.
    pub mouse: bool,
    pub zindex: i64,
    /// Among those with the same `zindex`.
    pub order: i64,
    /// The row and column on Neovim's whole screen, where Neovim keeps it inside. Right only for one that
    /// stands on that screen: the windows of the layout are elsewhere for Kea.
    on_screen: (f64, f64),
    /// The pane that had the keys when it came. Only the server knows it.
    owner: Option<u64>,
}

/// What a float stands over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// Neovim's whole screen, which is the area of the tab.
    Area,
    /// This grid of a window.
    Window(u64),
}

/// Where the first cell of a float is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub over: Over,
    pub row: f64,
    pub col: f64,
}

/// What only Kea knows of the pane that a stream shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pane {
    /// Its own grid. `None`: it has no window yet.
    pub grid: Option<u64>,
    /// Whether it is the one of this Neovim that has the keys.
    pub is_current: bool,
    /// Neovim waits for a key, and can draw nothing until it comes.
    pub waits: bool,
    /// The register that Neovim records the keys into.
    pub records: Option<char>,
}

/// What gets the next key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeysGoTo {
    Pane,
    /// The float with this grid.
    Float(u64),
    CommandLine,
    /// Something that is not in the picture, such as another pane of the same Neovim.
    Elsewhere,
}

/// Neovim's whole screen.
pub const WHOLE: u64 = 1;
/// The rows of the messages have this number, which Neovim never gets to.
const MESSAGES: u64 = 1 << 40;
/// The deepest chain of floats that stand on floats.
const DEEPEST: usize = 32;

/// Every grid of one Neovim, changed by its `redraw` events. Grid 1 is the whole screen. Each
/// window has one of its own, and so have the messages.
#[derive(Default)]
pub struct Screen {
    grids: BTreeMap<u64, Grid>,
    places: BTreeMap<u64, Place>,
    /// The last `win_viewport` and `win_viewport_margins` of each grid, as they came.
    viewports: BTreeMap<(u64, &'static str), Vec<Value>>,
    /// How many rows the text of each grid moved up since somebody took it.
    scrolled: BTreeMap<u64, i64>,
    messages: Option<Messages>,
    talk: Talk,
    /// The parts of the event [`CARD`].
    card: Vec<Value>,
    /// On the server.
    offers: Offers,
    /// In the picture of a client: the parts of the event [`MENU`].
    menu: Vec<Value>,
    /// On the server.
    keys: Hints,
    /// In the picture of a client: the parts of the event [`HINTS`].
    hints: Vec<Value>,
    command: Command,
    cursor: Cursor,
    /// Such as `normal`, `insert`, or `cmdline_normal`, and its place in `modes`.
    mode: (String, usize),
    /// The arguments of events that hold until the next one with the same name: `mode_info_set`,
    /// `default_colors_set`.
    latest: BTreeMap<&'static str, Vec<Value>>,
    /// The arguments of `hl_attr_define`, by the ID of the highlight.
    highlights: BTreeMap<u64, Vec<Value>>,
    /// Which highlight a group has now (`hl_group_set`).
    groups: BTreeMap<String, u64>,
    options: BTreeMap<String, Value>,
    /// How many lines each closed fold has that a window shows, from top to bottom.
    folds: BTreeMap<u64, Vec<u64>>,
    /// The windows that show a Markdown file as a page.
    pages: BTreeMap<u64, Page>,
    is_busy: bool,
    pane: Pane,
}

impl Screen {
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn mode(&self) -> &str {
        &self.mode.0
    }

    /// The form of the cursor in this mode, as in `mode_info_set`: `cursor_shape`, `cell_percentage`,
    /// `attr_id`, and more.
    pub fn cursor_form(&self) -> Option<&Value> {
        let modes = self.latest.get("mode_info_set")?.get(1)?.as_array()?;
        modes.get(self.mode.1)
    }

    /// Neovim works, and wants no cursor meanwhile.
    pub fn is_busy(&self) -> bool {
        self.is_busy
    }

    /// The pane of a stream. The server's own picture has none.
    pub fn pane(&self) -> Pane {
        self.pane
    }

    pub fn grid(&self, id: u64) -> Option<&Grid> {
        self.grids.get(&id)
    }

    /// The attributes of a highlight, and what it means: the list `info` of `hl_attr_define`, with
    /// the names of its groups (`:help ui-hlstate`).
    pub fn highlight(&self, id: u64) -> Option<(&Value, &Value)> {
        let args = self.highlights.get(&id)?;
        Some((args.get(1)?, args.get(3)?))
    }

    /// The row of the pane with the match that `:s///c` asks about. Neovim does not put its cursor there.
    pub fn match_row(&self) -> Option<usize> {
        let grid = self.grids.get(&self.pane.grid?)?;
        let is_match = |cell: &Cell| {
            let info = self.highlights.get(&cell.highlight);
            let names = info
                .and_then(|args| args.get(3)?.as_array())
                .into_iter()
                .flatten();
            let mut names = names.filter_map(|item| field(item, "ui_name")?.as_str());
            names.any(|name| name == "IncSearch")
        };
        (grid.cells.iter()).position(|row| row.iter().any(is_match))
    }

    /// The highlight that a group has now, such as `Normal`.
    pub fn group(&self, name: &str) -> Option<u64> {
        self.groups.get(name).copied()
    }

    /// The text, background, and special colour that Neovim takes where a highlight has none. -1: none.
    pub fn default_colors(&self) -> Option<[i64; 3]> {
        let args = self.latest.get("default_colors_set")?;
        let color = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or(-1);
        Some([color(0), color(1), color(2)])
    }

    /// The last `win_viewport` of a grid: grid, window, first and last line, line and column of the
    /// cursor, number of lines, and how far it scrolled.
    pub fn viewport(&self, id: u64) -> Option<&[Value]> {
        let args = self.viewports.get(&(id, "win_viewport"))?;
        Some(args)
    }

    /// The page that the pane shows in the place of its grid, and its window.
    pub fn page(&self) -> Option<(u64, &Page)> {
        let window = self.places.get(&self.pane.grid?)?.window();
        let page = self.pages.get(&window)?;
        // Its text comes a moment after it.
        (page.tick > 0).then_some((window, page))
    }

    /// How many lines each closed fold of a grid has, from top to bottom.
    pub fn folds(&self, id: u64) -> &[u64] {
        let place = self.places.get(&id);
        let folds = place.and_then(|place| self.folds.get(&place.window()));
        folds.map_or(&[], Vec::as_slice)
    }

    /// How many rows the text of each grid moved up (down when negative) since the last call. A closed fold is one
    /// row, and a line that wraps is as many as it has.
    pub fn take_scrolled(&mut self) -> BTreeMap<u64, i64> {
        std::mem::take(&mut self.scrolled)
    }

    /// The floats that are drawn, from the lowest to the highest.
    pub fn floats(&self) -> Vec<(u64, &Float)> {
        let mut floats: Vec<_> = (self.places.iter())
            .filter_map(|(id, place)| match place {
                Place::Float { float, .. } => Some((*id, float)),
                Place::Window { .. } | Place::Hidden { .. } => None,
            })
            .collect();
        floats.sort_by_key(|(id, float)| (float.zindex, float.order, *id));
        floats
    }

    /// Where a float stands. `None`: it is no float, or stands on something that is not there.
    ///
    /// One on a window keeps the place that its anchor gives, also outside of that window. Whoever draws
    /// it keeps it in the area.
    pub fn placed(&self, id: u64) -> Option<Placed> {
        self.placed_in(id, DEEPEST)
    }

    fn placed_in(&self, id: u64, deepest: usize) -> Option<Placed> {
        let Some(Place::Float { float, .. }) = self.places.get(&id) else {
            return None;
        };
        if float.to == WHOLE {
            let (row, col) = float.on_screen;
            let over = Over::Area;
            return Some(Placed { over, row, col });
        }
        let below = match self.places.get(&float.to)? {
            Place::Window { .. } | Place::Hidden { .. } => Placed {
                over: Over::Window(float.to),
                row: 0.0,
                col: 0.0,
            },
            Place::Float { .. } => self.placed_in(float.to, deepest.checked_sub(1)?)?,
        };
        let grid = self.grids.get(&id)?;
        let up = match float.anchor.contains('S') {
            true => grid.cells.len(),
            false => 0,
        };
        let left = match float.anchor.contains('E') {
            true => grid.cols,
            false => 0,
        };
        Some(Placed {
            row: below.row + float.row - up as f64,
            col: below.col + float.col - left as f64,
            ..below
        })
    }

    /// What gets the next key, for the pane of a stream.
    pub fn keys_go_to(&self) -> KeysGoTo {
        let at = self.cursor.grid;
        match self.places.get(&at) {
            _ if !self.pane.is_current => KeysGoTo::Elsewhere,
            _ if self.mode.0.starts_with("cmdline") => KeysGoTo::CommandLine,
            _ if self.pane.grid == Some(at) => KeysGoTo::Pane,
            Some(Place::Float { .. }) => KeysGoTo::Float(at),
            _ => KeysGoTo::Elsewhere,
        }
    }

    /// What somebody types after `:`, `/`, or `?`. On the server, also a question, which a client gets by itself
    /// ([`Screen::question`]).
    pub fn command_line(&self) -> Option<CommandLine> {
        self.command.seen()
    }

    /// The messages, when some of their rows are shown.
    pub fn message_rows(&self) -> Option<&Messages> {
        let height = self.grids.get(&WHOLE)?.cells.len();
        self.messages.as_ref().filter(|at| at.row < height)
    }

    /// What the person is asked, on the server.
    pub fn question(&self) -> Option<Question> {
        self.talk.question(self.command_line().as_ref())
    }

    /// On the server.
    pub(crate) fn talk(&self) -> &Talk {
        &self.talk
    }

    /// The notes have numbers above this one.
    pub fn count_notes_from(&mut self, number: u64) {
        self.talk.count_from(number);
    }

    /// What Neovim said last, each with its pane, the oldest first. On the server.
    pub fn last_notes(&self) -> impl Iterator<Item = (Option<u64>, &Note)> {
        self.talk.notes()
    }

    /// The errors that Neovim said, the oldest first. On the server.
    pub fn errors(&self) -> impl Iterator<Item = String> {
        self.talk.errors()
    }

    /// In the picture of a client.
    pub fn notes(&self) -> &Notes {
        self.talk.told_notes()
    }

    /// What stands at a word.
    pub fn card(&self) -> Option<Card> {
        Card::read(&self.card)
    }

    /// The menu of a completion.
    pub fn menu(&self) -> Option<Menu> {
        Menu::read(&self.menu)
    }

    /// The text from this row and column of a grid to the cursor.
    fn typed_since(&self, [row, col, grid]: [u64; 3]) -> String {
        let grid = self.grids.get(&grid);
        let cells = grid.and_then(|grid| grid.cells.get(row as usize));
        let to = self.cursor.col;
        let cells = cells
            .and_then(|cells| cells.get(col as usize..to))
            .unwrap_or(&[]);
        cells.iter().map(|cell| &cell.text[..]).collect()
    }

    /// What can follow the keys of a command that is not whole.
    pub fn hints(&self) -> Vec<Hint> {
        Hint::read(&self.hints)
    }

    /// On the server.
    pub(crate) fn hint_args(&self) -> Vec<Value> {
        self.keys.args(self.mode())
    }

    /// On the server.
    pub(crate) fn offers(&self) -> &Offers {
        &self.offers
    }

    pub(crate) fn card_args(&self) -> &[Value] {
        &self.card
    }

    pub fn foot(&self) -> &Foot {
        self.talk.foot()
    }

    /// Whether a command wrote something that nobody took ([`Screen::take_list`]).
    pub fn has_output(&self) -> bool {
        self.talk.has_output()
    }

    /// See [`Talk::take_list`].
    pub fn take_list(&mut self) -> Option<Vec<Piece>> {
        self.talk.take_list()
    }

    /// See [`Talk::typed`].
    pub fn typed(&mut self) {
        self.talk.typed();
    }

    /// The grid of a window. Neovim can say it before it draws there.
    pub fn id_of(&self, window: u64) -> Option<u64> {
        let is_it = |place: &Place| place.window() == window;
        let (id, _) = self.places.iter().find(|(_, place)| is_it(place))?;
        Some(*id)
    }

    pub fn grid_of(&self, window: u64) -> Option<(u64, &Grid)> {
        let id = self.id_of(window)?;
        self.grids.get(&id).map(|grid| (id, grid))
    }

    /// What Neovim said since the last key, and the command line, such as a question and its answer. In the picture of
    /// a client, the rows of [`Screen::rows_events`].
    pub fn messages(&self) -> Vec<String> {
        let line = self.command_line();
        let drawn = self.message_rows().and_then(|at| self.grids.get(&at.grid));
        let mut rows = match drawn {
            Some(grid) => grid.text(),
            None => self.said(line.as_ref()),
        };
        if let Some(line) = line {
            rows.extend(line.whole().lines().map(str::to_owned));
        }
        rows.retain(|row| !row.trim().is_empty());
        rows
    }

    /// The text of a question takes the place of what was said before.
    fn said(&self, line: Option<&CommandLine>) -> Vec<String> {
        let asks = line.is_some_and(|line| matches!(line.kind, Kind::Question { .. }));
        let asked = if asks {
            self.talk.asked_rows()
        } else {
            Vec::new()
        };
        match asked.is_empty() {
            true => self.talk.rows().to_vec(),
            false => asked,
        }
    }

    /// `line`: when the client does not draw it.
    pub(crate) fn rows_of_messages(&self, line: Option<CommandLine>) -> Rows {
        Rows {
            said: self.said(line.as_ref()),
            keys: self.talk.foot().keys.clone(),
            line,
        }
    }

    /// The messages as Neovim would write them at the end of its screen.
    pub(crate) fn rows_events(&self, rows: &Rows) -> Vec<Value> {
        let Some(whole) = self.grids.get(&WHOLE) else {
            return Vec::new();
        };
        let (cols, height) = (whole.cols, whole.cells.len());
        let cells = |text: &str| -> Vec<String> { text.chars().map(String::from).collect() };
        let mut all: Vec<Vec<String>> = Vec::new();
        for text in &rows.said {
            let mut text = text.clone();
            // The number of a match is at the end of the row, before the keys.
            if text.starts_with(['/', '?'])
                && let Some(at) = text.rfind('[').filter(|_| text.ends_with(']'))
            {
                let free = cols.saturating_sub(12 + text.chars().count());
                text.insert_str(at, &" ".repeat(free));
            }
            all.extend(cells(&text).chunks(cols.max(1)).map(<[_]>::to_vec));
        }
        let mut cursor = None;
        if let Some(line) = &rows.line {
            let (typed, (row, col)) = line.rows(cols);
            cursor = Some((all.len() + row, col));
            all.extend(typed);
        } else if !rows.keys.is_empty() {
            let at = cols.saturating_sub(11);
            let last = match all.last_mut() {
                Some(last) if last.len() < at => last,
                _ => {
                    all.push(Vec::new());
                    all.last_mut().expect("it was just put there")
                }
            };
            last.resize(at, " ".to_owned());
            last.extend(cells(&rows.keys).into_iter().take(cols - at));
        }
        // The end is what counts.
        let over = all.len().saturating_sub(height);
        all.drain(..over);
        let (id, count) = (Value::from(MESSAGES), all.len());
        let mut events = vec![
            event(
                "grid_resize",
                vec![id.clone(), (cols as u64).into(), (count as u64).into()],
            ),
            event("grid_clear", vec![id.clone()]),
        ];
        for (at, row) in all.iter().enumerate() {
            let cells = row.iter().map(|text| vec![text.as_str().into(), 0.into()]);
            let cells = cells.map(Value::Array).collect();
            let args = vec![
                id.clone(),
                (at as u64).into(),
                0.into(),
                Value::Array(cells),
                false.into(),
            ];
            events.push(event("grid_line", args));
        }
        let place = vec![
            id.clone(),
            ((height - count) as u64).into(),
            false.into(),
            " ".into(),
        ];
        events.push(event("msg_set_pos", place));
        events.push(match cursor {
            Some((row, col)) => {
                let row = row.saturating_sub(over) as u64;
                event(
                    "grid_cursor_goto",
                    vec![id, row.into(), (col as u64).into()],
                )
            }
            None => self.cursor_event(),
        });
        events
    }

    /// Takes over the events of one `redraw`. `true`: with them the picture is whole (`flush`).
    pub fn redraw(&mut self, events: &[Value]) -> bool {
        let mut whole = false;
        for event in events {
            let Some([name, calls @ ..]) = event.as_array().map(Vec::as_slice) else {
                continue;
            };
            let name = name.as_str().unwrap_or_default();
            for call in calls {
                self.event(name, call.as_array().map(Vec::as_slice).unwrap_or_default());
            }
            whole = name == "flush";
            if whole {
                self.keys.flush();
            }
            if whole && let Some(place) = self.offers.place() {
                let typed = self.typed_since(place);
                self.offers.typed(typed);
            }
        }
        whole
    }

    fn event(&mut self, name: &str, args: &[Value]) {
        let int = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or(0);
        let index = |i: usize| usize::try_from(int(i)).unwrap_or(0);
        let id = int(0).unsigned_abs();
        let highlights = &self.highlights;
        let level = |id| level_of(highlights.get(&id).and_then(|args| args.get(3)));
        let is_talk = self.talk.event(name, args, level);
        if name == "msg_showcmd" {
            self.keys.typed(&self.talk.foot().keys);
        }
        if is_talk || self.command.event(name, args) || self.offers.event(name, args) {
            return;
        }
        match name {
            "mode_change" => self.mode = (text(args.first()), index(1)),
            "mode_info_set" => drop(self.latest.insert("mode_info_set", args.to_vec())),
            "default_colors_set" => drop(self.latest.insert("default_colors_set", args.to_vec())),
            "hl_attr_define" => drop(self.highlights.insert(id, args.to_vec())),
            "hl_group_set" => drop(self.groups.insert(text(args.first()), index(1) as u64)),
            "option_set" => {
                let value = args.get(1).cloned().unwrap_or(Value::Nil);
                self.options.insert(text(args.first()), value);
            }
            "busy_start" => self.is_busy = true,
            "busy_stop" => self.is_busy = false,
            "grid_cursor_goto" => {
                self.cursor = Cursor {
                    grid: id,
                    row: index(1),
                    col: index(2),
                };
            }
            "grid_resize" => {
                let grid = self.grids.entry(id).or_default();
                grid.resize(index(1).min(MOST.0), index(2).min(MOST.1));
            }
            "grid_line" => {
                let cells = args.get(3).and_then(Value::as_array).map(Vec::as_slice);
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.line(index(1), index(2), cells.unwrap_or_default());
                }
            }
            "grid_clear" => {
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.cells
                        .iter_mut()
                        .for_each(|row| row.fill(Cell::blank()));
                }
            }
            "grid_scroll" => {
                let [top, bot, left, right] = [1, 2, 3, 4].map(index);
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.scroll(top, bot, left, right, int(5));
                }
            }
            "grid_destroy" => {
                self.grids.remove(&id);
                self.places.remove(&id);
                self.scrolled.remove(&id);
                self.viewports.retain(|(grid, _), _| *grid != id);
            }
            // `[grid, win, …]`
            "win_pos" | "win_external_pos" => {
                let (window, args) = (handle(args.get(1)), args.to_vec());
                self.places.insert(id, Place::Window { window, args });
            }
            "win_float_pos" => {
                let mut float = Float::read(args);
                if let Some(Place::Float { float: before, .. }) = self.places.get(&id) {
                    float.owner = before.owner;
                }
                let args = args.to_vec();
                self.places.insert(id, Place::Float { float, args });
            }
            // The window stays, and is only not drawn now.
            "win_hide" => {
                if let Some(place) = self.places.get_mut(&id) {
                    let window = place.window();
                    *place = Place::Hidden { window };
                }
            }
            "win_close" => {
                if let Some(place) = self.places.remove(&id) {
                    self.folds.remove(&place.window());
                    self.pages.remove(&place.window());
                }
            }
            "win_viewport" => {
                *self.scrolled.entry(id).or_default() += int(7);
                self.viewports.insert((id, "win_viewport"), args.to_vec());
            }
            "win_viewport_margins" => {
                let margins = (id, "win_viewport_margins");
                self.viewports.insert(margins, args.to_vec());
            }
            // `[grid, row, scrolled, …]`
            "msg_set_pos" => {
                self.messages = Some(Messages {
                    grid: id,
                    row: index(1),
                });
            }
            FOLDS => {
                let folds = args.get(1).and_then(Value::as_array);
                let folds = folds.into_iter().flatten().filter_map(Value::as_u64);
                self.folds.insert(id, folds.collect());
            }
            PAGE => match args.get(1).and_then(Value::as_str) {
                Some("off") => drop(self.pages.remove(&id)),
                _ => self.pages.entry(id).or_default().takes(&args[1..]),
            },
            CARD => self.card = args.to_vec(),
            MENU => self.menu = args.to_vec(),
            HINTS => self.hints = args.to_vec(),
            KEYS => self.keys.takes(args),
            PANE => {
                self.pane = Pane {
                    grid: args.first().and_then(Value::as_u64),
                    is_current: args.get(1).and_then(Value::as_bool) == Some(true),
                    waits: args.get(2).and_then(Value::as_bool) == Some(true),
                    records: text(args.get(3)).chars().next(),
                };
            }
            _ => {}
        }
    }

    // ---- The same picture as events ----

    /// Each float that is new belongs to this pane, which has the keys, and so does one whose pane is gone.
    /// Neovim does not say which pane one on its whole screen came from, and another tab must not show it.
    pub fn adopt(&mut self, pane: u64, panes: &[u64]) {
        for place in self.places.values_mut() {
            if let Place::Float { float, .. } = place
                && float.owner.is_none_or(|owner| !panes.contains(&owner))
            {
                float.owner = Some(pane);
            }
        }
        self.talk.adopt(pane, panes);
    }

    /// The grids that the picture of a pane has: that of its window, and its floats.
    pub(crate) fn grids_of(&self, pane: u64, own: Option<u64>) -> BTreeSet<u64> {
        let floats =
            (self.floats().into_iter()).filter_map(|(id, float)| match self.placed(id)?.over {
                Over::Area => float.owner.is_none_or(|owner| owner == pane).then_some(id),
                Over::Window(grid) => (Some(grid) == own).then_some(id),
            });
        let all = floats.chain(own);
        all.filter(|id| self.grids.contains_key(id)).collect()
    }

    /// Everything but the grids. Of the whole screen only its size, because nobody sees it.
    pub(crate) fn base(&self) -> Vec<Value> {
        let mut events = Vec::new();
        for (name, value) in &self.options {
            events.push(event(
                "option_set",
                vec![name.as_str().into(), value.clone()],
            ));
        }
        for (name, args) in &self.latest {
            events.push(event(name, args.clone()));
        }
        for args in self.highlights.values() {
            events.push(event("hl_attr_define", args.clone()));
        }
        for (name, id) in &self.groups {
            events.push(event(
                "hl_group_set",
                vec![name.as_str().into(), (*id).into()],
            ));
        }
        for (window, folds) in &self.folds {
            let folds = folds.iter().map(|lines| Value::from(*lines)).collect();
            events.push(event(FOLDS, vec![(*window).into(), Value::Array(folds)]));
        }
        for (window, page) in &self.pages {
            events.extend(page.events(*window));
        }
        if let Some(whole) = self.grids.get(&WHOLE) {
            events.push(whole.size_event(WHOLE));
        }
        let (mode, at) = &self.mode;
        events.push(event(
            "mode_change",
            vec![mode.as_str().into(), (*at as u64).into()],
        ));
        if self.is_busy {
            events.push(event("busy_start", vec![]));
        }
        events.push(self.cursor_event());
        events
    }

    pub(crate) fn cursor_event(&self) -> Value {
        let Cursor { grid, row, col } = self.cursor;
        let at = vec![grid.into(), (row as u64).into(), (col as u64).into()];
        event("grid_cursor_goto", at)
    }

    /// A grid with all its cells, for somebody who does not have it.
    pub(crate) fn again(&self, id: u64) -> Vec<Value> {
        let Some(grid) = self.grids.get(&id) else {
            return Vec::new();
        };
        let mut events = vec![grid.size_event(id), event("grid_clear", vec![id.into()])];
        events.extend(grid.lines(id));
        match self.places.get(&id) {
            Some(Place::Window { args, .. }) => events.push(event("win_pos", args.clone())),
            Some(Place::Float { args, .. }) => events.push(event("win_float_pos", args.clone())),
            Some(Place::Hidden { .. }) | None => {}
        }
        for ((_, name), args) in self.viewports.range((id, "")..(id + 1, "")) {
            events.push(event(name, args.clone()));
        }
        events
    }
}

/// The messages as rows, for a client that does not draw them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Rows {
    said: Vec<String>,
    line: Option<CommandLine>,
    /// Of a command that is not whole.
    keys: String,
}

impl Rows {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Rows::default()
    }
}

/// `info`: what a highlight means (`:help ui-hlstate`).
fn level_of(info: Option<&Value>) -> Level {
    let names = info.and_then(Value::as_array).into_iter().flatten();
    let names = names.filter_map(|item| field(item, "hi_name")?.as_str());
    let levels = names.map(|name| match name {
        "ErrorMsg" => Level::Error,
        "WarningMsg" => Level::Warning,
        _ => Level::Info,
    });
    levels.max().unwrap_or(Level::Info)
}

/// The event that Kea adds to those of Neovim: grid or nil, whether it is the current pane, and whether
/// Neovim waits for a key.
pub(crate) const PANE: &str = "kea_pane";

/// Another event of Kea: a window, and how many lines each of its closed folds has. `editor.lua` sends it.
pub const FOLDS: &str = "kea_folds";

impl Pane {
    pub(crate) fn event(self) -> Value {
        let grid = self.grid.map_or(Value::Nil, Value::from);
        event(
            PANE,
            vec![
                grid,
                self.is_current.into(),
                self.waits.into(),
                self.records.map(String::from).unwrap_or_default().into(),
            ],
        )
    }
}

pub(crate) fn event(name: &str, args: Vec<Value>) -> Value {
    Value::Array(vec![name.into(), Value::Array(args)])
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

impl Place {
    fn window(&self) -> u64 {
        match self {
            Place::Window { window, .. } | Place::Hidden { window } => *window,
            Place::Float { float, .. } => float.window,
        }
    }
}

impl Float {
    /// `[grid, win, anchor, anchor_grid, anchor_row, anchor_col, mouse, zindex, compindex, screen_row,
    /// screen_col]`
    fn read(args: &[Value]) -> Float {
        let number = |i: usize| args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        let whole = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or(0);
        Float {
            window: handle(args.get(1)),
            anchor: text(args.get(2)),
            to: whole(3).unsigned_abs(),
            row: number(4),
            col: number(5),
            mouse: args.get(6).and_then(Value::as_bool) == Some(true),
            zindex: whole(7),
            order: whole(8),
            on_screen: (number(9), number(10)),
            owner: None,
        }
    }
}

impl Grid {
    /// These rows in `cols` columns: what does not fit into one goes on in the next. `at`: the row and the column of
    /// the cursor in them, which comes back as where it is then.
    pub fn wrap(rows: &[&[Cell]], cols: usize, at: (usize, usize)) -> (Grid, (usize, usize)) {
        let cols = cols.max(2);
        let mut grid = Grid {
            cols,
            cells: Vec::new(),
        };
        let mut cursor = (rows.len(), 0);
        for (y, row) in rows.iter().enumerate() {
            let is_text = |cell: &Cell| cell.text != " ";
            let mut end = row.iter().rposition(is_text).map_or(0, |last| last + 1);
            if y == at.0 {
                end = end.max(at.1 + 1).min(row.len());
            }
            let mut from = 0;
            loop {
                let mut to = (from + cols).min(end);
                // Not between the halves of a wide character.
                if to < end && row[to].text.is_empty() {
                    to -= 1;
                }
                if y == at.0 && (from..to.max(from + 1)).contains(&at.1) {
                    cursor = (grid.cells.len(), at.1 - from);
                }
                let mut cells = row[from..to].to_vec();
                cells.resize_with(cols, Cell::blank);
                grid.cells.push(cells);
                from = to;
                if from >= end {
                    break;
                }
            }
        }
        (grid, cursor)
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> &[Vec<Cell>] {
        &self.cells
    }

    /// Its rows, without the spaces at their ends.
    pub fn text(&self) -> Vec<String> {
        let row = |cells: &Vec<Cell>| {
            let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
            text.trim_end().to_owned()
        };
        self.cells.iter().map(row).collect()
    }

    fn size_event(&self, id: u64) -> Value {
        let (cols, rows) = (self.cols as u64, self.cells.len() as u64);
        event("grid_resize", vec![id.into(), cols.into(), rows.into()])
    }

    /// Its rows as `grid_line` events, without those that are blank.
    fn lines(&self, id: u64) -> impl Iterator<Item = Value> {
        let is_blank = |row: &Vec<Cell>| row.iter().all(|cell| *cell == Cell::blank());
        let rows = self.cells.iter().enumerate();
        rows.filter(move |(_, row)| !is_blank(row))
            .map(move |(at, row)| {
                let cells = row.chunk_by(|a, b| a == b).map(|same| {
                    let Cell { text, highlight } = &same[0];
                    let many = same.len() as u64;
                    Value::Array(vec![text.as_str().into(), (*highlight).into(), many.into()])
                });
                let cells = Value::Array(cells.collect());
                let args = vec![id.into(), (at as u64).into(), 0.into(), cells, false.into()];
                event("grid_line", args)
            })
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.cells.resize_with(rows, Vec::new);
        for row in &mut self.cells {
            row.resize_with(cols, Cell::blank);
        }
    }

    /// `cells` are `[text, highlight?, repeat?]`, written from `col` on. One without a highlight
    /// has the one of the cell before it.
    fn line(&mut self, row: usize, col: usize, cells: &[Value]) {
        let Some(row) = self.cells.get_mut(row) else {
            return;
        };
        let mut col = col;
        let mut highlight = 0;
        for cell in cells {
            let cell = cell.as_array().map(Vec::as_slice).unwrap_or_default();
            let text = cell.first().and_then(Value::as_str).unwrap_or_default();
            highlight = cell.get(1).and_then(Value::as_u64).unwrap_or(highlight);
            let repeat = cell.get(2).and_then(Value::as_u64).unwrap_or(1);
            let repeat = usize::try_from(repeat).unwrap_or(usize::MAX);
            let end = col.saturating_add(repeat).min(row.len());
            for cell in row.get_mut(col..end).unwrap_or_default() {
                text.clone_into(&mut cell.text);
                cell.highlight = highlight;
            }
            col = end;
        }
    }

    /// Moves the region `top..bot` × `left..right` up by `rows` (down when negative). The rows it
    /// leaves keep their old cells; Neovim draws them again with `grid_line`.
    fn scroll(&mut self, top: usize, bot: usize, left: usize, right: usize, rows: i64) {
        let bot = bot.min(self.cells.len());
        let right = right.min(self.cols);
        let n = usize::try_from(rows.unsigned_abs()).unwrap_or(usize::MAX);
        if top >= bot || left >= right || n == 0 || n >= bot - top {
            return;
        }
        let mut copy = |to: usize, from: usize| {
            let moved = self.cells[from][left..right].to_vec();
            self.cells[to][left..right].clone_from_slice(&moved);
        };
        if rows > 0 {
            (top..bot - n).for_each(|to| copy(to, to + n));
        } else {
            (top + n..bot).rev().for_each(|to| copy(to, to - n));
        }
    }
}

/// The number of a window, which Neovim sends as an extension value with a MessagePack number in
/// it. 0 when it is not one.
pub fn handle(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Ext(_, data)) => (rmpv::decode::read_value(&mut data.as_slice()).ok())
            .and_then(|number| number.as_u64())
            .unwrap_or(0),
        Some(value) => value.as_u64().unwrap_or(0),
        None => 0,
    }
}
