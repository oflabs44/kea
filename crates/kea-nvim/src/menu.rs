//! The menu of a completion as data (`ext_popupmenu`, `:help ui-popupmenu`). The server keeps an [`Offers`] from Neovim's
//! events, and a client gets the rows around the chosen one, and reads a [`Menu`] from them.

use rmpv::Value;

use crate::card::{Part, index, list, text};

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
    /// So many signs are before the word, see [`Offers::typed`].
    signs: usize,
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
        let text = |at| list(self.rows.get(at)).first()?.as_str();
        // For some servers the word begins with the `.` before it, and no row shows that.
        let first = text(0).unwrap_or_default();
        let is_sign =
            |c: &char| !c.is_alphanumeric() && !"_$".contains(*c) && !first.starts_with(*c);
        let signs = now.chars().take_while(is_sign).count();
        let now: String = now.chars().skip(signs).collect();
        let chosen = self.chosen.and_then(text);
        // A row that somebody walks to can put its text there.
        if !chosen.is_some_and(|row| row.starts_with(&now)) {
            self.typed = now;
        }
        self.signs = signs;
    }

    pub(crate) fn place(&self) -> Option<[u64; 3]> {
        (!self.rows.is_empty()).then_some(self.place)
    }

    pub(crate) fn args(&self) -> Vec<Value> {
        let last = self.rows.len().saturating_sub(MOST);
        let before = self.chosen.unwrap_or(0).saturating_sub(MOST / 2).min(last);
        let rows = self.rows.iter().skip(before).take(MOST);
        let short = |row: &Value, at| {
            let whole = text(list(Some(row)).get(at)).unwrap_or_default();
            whole.chars().take(LONGEST).collect::<String>()
        };
        let rows = rows.map(|row| {
            let kind = short(row, 1);
            let is_old = kind.ends_with(OLD);
            let kind = kind.trim_end_matches(OLD);
            let [text, from] = [0, 2].map(|at| short(row, at).into());
            Value::Array(vec![text, kind.into(), from, is_old.into()])
        });
        let rows = Value::Array(rows.collect());
        let [row, col, _] = self.place;
        let col = col + self.signs as u64;
        let chosen = self.chosen.map_or(Value::Nil, |at| (at as u64).into());
        let [all, before] = [self.rows.len(), before].map(|count| Value::from(count as u64));
        let mut args = vec![
            row.into(),
            col.into(),
            all,
            before,
            chosen,
            rows,
            self.typed.as_str().into(),
        ];
        args.extend(self.about.iter().cloned());
        args
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_begins_after_a_sign_that_no_row_has() {
        let row = |text: &str| Value::Array([text, "", "", ""].map(Value::from).to_vec());
        let menu = |rows: &[&str], typed: &str| {
            let rows = rows.iter().map(|text| row(text)).collect();
            let args = [
                Value::Array(rows),
                (-1).into(),
                1.into(),
                6.into(),
                2.into(),
            ];
            let mut offers = Offers::default();
            offers.event("popupmenu_show", &args);
            offers.typed(typed.to_owned());
            let menu = Menu::read(&offers.args()).unwrap();
            (menu.col, menu.typed)
        };
        assert_eq!(menu(&["map", "some"], ".m"), (7, "m".to_owned()));
        assert_eq!(menu(&["map", "some"], "m"), (6, "m".to_owned()));
        assert_eq!(menu(&[".env"], ".e"), (6, ".e".to_owned()));
        assert_eq!(menu(&["$state"], "$s"), (6, "$s".to_owned()));
    }
}
