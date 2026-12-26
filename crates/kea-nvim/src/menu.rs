//! The menu of a completion as data (`ext_popupmenu`, `:help ui-popupmenu`). The server keeps an [`Offers`] from Neovim's
//! events, and a client that draws the menu gets the rows around the chosen one, and reads a [`Menu`] from them. Every
//! other client gets a float with rows.

use rmpv::Value;

use crate::card::{Part, index, list, text};
use crate::screen::event;

/// The event that a client gets: the parts of a [`Menu`], or nothing when none is open.
pub(crate) const MENU: &str = "kea_menu";
/// `[most, parts]`: `pumheight`, and what is known about the chosen row. `editor.lua` sends it.
pub const ABOUT: &str = "kea_about";

/// So many rows go to a client, around the chosen one.
const MOST: usize = 50;
/// In characters. A type can be very long.
const LONGEST: usize = 200;
/// At the end of the kind of what one should not use any more. Neovim has no place for it, so `setup.lua` puts it there.
const OLD: char = '\u{336}';
/// The float has this number, which Neovim never gets to.
const FLOAT: u64 = (1 << 40) + 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    /// Where the word begins, in the grid of the pane.
    pub row: usize,
    pub col: usize,
    /// How many rows there are, and how many come before `rows`.
    pub all: usize,
    pub before: usize,
    /// Among all of them.
    pub chosen: Option<usize>,
    pub rows: Vec<Offer>,
    /// What somebody typed, without what a chosen row put there.
    pub typed: String,
    /// So many rows show at once. 0: as many as there is room for.
    pub most: usize,
    /// What is known about the chosen one.
    pub about: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub text: String,
    /// Such as `Function`, or what a plugin writes there.
    pub kind: String,
    /// Its type, or where it comes from.
    pub from: String,
    /// One should not use it any more.
    pub is_old: bool,
}

/// What Neovim offers, on the server.
#[derive(Debug, Default)]
pub(crate) struct Offers {
    rows: Vec<Value>,
    /// The row, the column, and the grid.
    place: [u64; 3],
    chosen: Option<usize>,
    typed: String,
    about: Vec<Value>,
}

impl Offers {
    /// `true`: the event is one of the menu.
    pub(crate) fn event(&mut self, name: &str, args: &[Value]) -> bool {
        match name {
            // `[items, selected, row, col, grid]`
            "popupmenu_show" => {
                self.rows = list(args.first()).to_vec();
                self.chosen = index(args.get(1));
                self.place = [2, 3, 4].map(|at| args.get(at).and_then(Value::as_u64).unwrap_or(0));
            }
            "popupmenu_select" => self.chosen = index(args.first()),
            "popupmenu_hide" => {
                self.rows.clear();
                self.typed.clear();
                self.about.clear();
            }
            ABOUT => self.about = args.to_vec(),
            _ => return false,
        }
        true
    }

    /// The menu is whole now, and this is what the text has from its place to the cursor.
    pub(crate) fn typed(&mut self, now: String) {
        let chosen = self
            .chosen
            .and_then(|at| list(self.rows.get(at)).first()?.as_str());
        // A row that somebody walks to can put its text there.
        if !chosen.is_some_and(|row| row.starts_with(&now)) {
            self.typed = now;
        }
    }

    pub(crate) fn place(&self) -> Option<[u64; 3]> {
        (!self.rows.is_empty()).then_some(self.place)
    }

    /// The rows around the chosen one, and how many come before them.
    fn around(&self, most: usize) -> (usize, &[Value]) {
        let last = self.rows.len().saturating_sub(most);
        let before = self.chosen.unwrap_or(0).saturating_sub(most / 2).min(last);
        (
            before,
            &self.rows[before..(before + most).min(self.rows.len())],
        )
    }

    pub(crate) fn args(&self) -> Vec<Value> {
        let (before, rows) = self.around(MOST);
        let short = |row: &Value, at| {
            let whole = text(list(Some(row)).get(at)).unwrap_or_default();
            whole.chars().take(LONGEST).collect::<String>()
        };
        let rows = rows.iter().map(|row| {
            let kind = short(row, 1);
            let is_old = kind.ends_with(OLD);
            let kind = kind.trim_end_matches(OLD);
            let [text, from] = [0, 2].map(|at| short(row, at).into());
            Value::Array(vec![text, kind.into(), from, is_old.into()])
        });
        let rows = Value::Array(rows.collect());
        let [row, col, _] = self.place.map(Value::from);
        let chosen = self.chosen.map_or(Value::Nil, |at| (at as u64).into());
        let [all, before] = [self.rows.len(), before].map(|count| Value::from(count as u64));
        let mut args = vec![
            row,
            col,
            all,
            before,
            chosen,
            rows,
            self.typed.as_str().into(),
        ];
        args.extend(self.about.iter().cloned());
        args
    }

    /// The same as a float with rows. `height`: of the grid that it stands on. `look`: the highlights of a row, and of
    /// the chosen one.
    pub(crate) fn float(&self, height: usize, look: [u64; 2]) -> Vec<Value> {
        let most = index(self.about.first()).filter(|most| *most > 0);
        let (before, _) = self.around(most.unwrap_or(10));
        let Some(menu) = Menu::read(&self.args()) else {
            return Vec::new();
        };
        let rows = menu.rows.iter().skip(before - menu.before);
        let rows: Vec<_> = rows.take(most.unwrap_or(10)).collect();
        let width = |of: fn(&Offer) -> &String| {
            let widths = rows.iter().map(|row| of(row).chars().count());
            widths.max().unwrap_or(0)
        };
        let [text, kind] = [width(|row| &row.text), width(|row| &row.kind)];
        let lines = rows.iter().map(|row| {
            let line = format!(" {:text$} {:kind$} {}", row.text, row.kind, row.from);
            line.trim_end().to_owned() + " "
        });
        let lines: Vec<_> = lines.collect();
        let cols = lines.iter().map(|line| line.chars().count()).max();
        let id = Value::from(FLOAT);
        let size = [cols.unwrap_or(0), lines.len()].map(|size| Value::from(size as u64));
        let mut events = vec![event(
            "grid_resize",
            [vec![id.clone()], size.to_vec()].concat(),
        )];
        for (at, line) in lines.iter().enumerate() {
            let look = look[usize::from(menu.chosen == Some(before + at))];
            let line = format!("{line:0$}", cols.unwrap_or(0));
            let cells = line
                .chars()
                .map(|c| Value::Array(vec![c.to_string().into(), look.into()]));
            let cells = Value::Array(cells.collect());
            let args = vec![
                id.clone(),
                (at as u64).into(),
                0.into(),
                cells,
                false.into(),
            ];
            events.push(event("grid_line", args));
        }
        let is_below = menu.row + 1 + lines.len() <= height || menu.row < lines.len();
        let (anchor, row) = if is_below {
            ("NW", menu.row + 1)
        } else {
            ("SW", menu.row)
        };
        let col = menu.col.saturating_sub(1);
        let place = [id, 0.into(), anchor.into(), self.place[2].into()];
        let at = [
            (row as f64).into(),
            (col as f64).into(),
            true.into(),
            100.into(),
            0.into(),
        ];
        events.push(event("win_float_pos", [&place[..], &at].concat()));
        events
    }
}

/// For a client that had the [`Offers::float`].
pub(crate) fn float_ends() -> Value {
    event("grid_destroy", vec![FLOAT.into()])
}

impl Menu {
    pub(crate) fn read(args: &[Value]) -> Option<Menu> {
        let rows = list(args.get(5)).iter().map(|row| {
            let row = list(Some(row));
            Some(Offer {
                text: text(row.first())?.replace(['\n', '\t'], " "),
                kind: text(row.get(1))?,
                from: text(row.get(2))?.replace(['\n', '\t'], " "),
                is_old: row.get(3)?.as_bool()?,
            })
        });
        Some(Menu {
            row: index(args.first())?,
            col: index(args.get(1))?,
            all: index(args.get(2))?,
            before: index(args.get(3))?,
            chosen: index(args.get(4)),
            rows: rows
                .collect::<Option<Vec<_>>>()
                .filter(|rows| !rows.is_empty())?,
            typed: text(args.get(6))?,
            most: index(args.get(7)).unwrap_or(10),
            about: list(args.get(8)).iter().filter_map(Part::read).collect(),
        })
    }
}
