//! The picture of one pane as a stream of bytes, for a client: Neovim's own `redraw` messages. First
//! come some with the whole picture, and then one for each time that Neovim finished to draw (`flush`),
//! with only what this pane shows. [`View`] makes them on the server, and [`Follower`] reads them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, Instant};

use rmpv::Value;

use crate::card::CARD;
use crate::command::{CommandLine, Kind};
use crate::menu::{self, MENU};
use crate::rpc::{self, Message, Reader};
use crate::screen::{Pane, Rows, Screen, WHOLE, event};
use crate::talk::{Foot, Notes, Question};

/// What one client has of a pane.
pub struct View {
    /// The number of the pane.
    id: u64,
    grids: BTreeSet<u64>,
    pane: Pane,
    draws: Draws,
    has: Has,
    /// It gets the notes from this number on.
    first_note: u64,
    /// When it got the last notes, and whether there are newer ones.
    noted: Option<Instant>,
    owes_notes: bool,
}

/// The least time between two events with notes: a plugin can say something without end.
const NOTES: Duration = Duration::from_millis(100);

/// What the client draws itself. The rest it gets as rows of messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Draws {
    pub command_line: bool,
    /// Notes, questions, and what the footer has of Neovim.
    pub messages: bool,
    /// The menu of a completion. Else it is a float.
    pub menu: bool,
}

/// What a client has beside the grids. Only the pane with the keys of its Neovim shows it, but for the notes.
#[derive(Debug, Default, PartialEq)]
struct Has {
    line: Option<CommandLine>,
    question: Option<Question>,
    notes: Notes,
    foot: Foot,
    card: Vec<Value>,
    menu: Vec<Value>,
    /// The events that make it.
    menu_float: Vec<Value>,
    rows: Rows,
}

impl Has {
    /// `first`: the number of the first note for this client.
    fn of(screen: &Screen, id: u64, pane: Pane, draws: Draws, first: u64) -> Has {
        let mut has = Has::default();
        if draws.messages {
            has.notes = screen.talk().notes_of(id, pane.is_current, first);
        }
        if !pane.is_current {
            return has;
        }
        match screen.offers().place() {
            Some([_, _, grid]) if draws.menu && pane.grid == Some(grid) => {
                has.menu = screen.offers().args();
            }
            Some(_) => has.menu_float = screen.menu_float(),
            None => {}
        }
        let line = screen.command_line();
        let asks = |line: &CommandLine| matches!(line.kind, Kind::Question { .. });
        let (question, line) = match line {
            Some(line) if asks(&line) => (Some(line), None),
            line => (None, line),
        };
        let (own, other) = match draws.command_line {
            true => (line, None),
            false => (None, line),
        };
        has.line = own;
        if draws.messages {
            has.question = question.and_then(|_| screen.question());
            has.foot = screen.foot().clone();
            has.card = screen.card_args().to_vec();
        } else {
            has.rows = screen.rows_of_messages(question.or(other));
        }
        has
    }

    /// The events for a client that has `before`. `draws`: it gets events of Neovim too, and those move the cursor.
    fn events(&self, before: &Has, screen: &Screen, draws: bool) -> Vec<Value> {
        let mut events = Vec::new();
        if self.line != before.line {
            events.push(CommandLine::event(self.line.as_ref()));
        }
        if self.question != before.question {
            events.push(Question::event(self.question.as_ref()));
        }
        if self.notes != before.notes {
            events.push(self.notes.event());
        }
        if self.foot != before.foot {
            events.push(self.foot.event());
        }
        if self.card != before.card {
            events.push(event(CARD, self.card.clone()));
        }
        if self.menu != before.menu {
            events.push(event(MENU, self.menu.clone()));
        }
        if self.menu_float != before.menu_float {
            match self.menu_float.is_empty() {
                true => events.push(menu::float_ends()),
                false => events.extend(self.menu_float.iter().cloned()),
            }
        }
        if self.rows != before.rows || draws && !self.rows.is_empty() {
            events.extend(screen.rows_events(&self.rows));
        }
        events
    }
}

impl View {
    pub fn new(id: u64, draws: Draws) -> View {
        View {
            id,
            grids: BTreeSet::new(),
            pane: Pane::default(),
            draws,
            has: Has::default(),
            first_note: 0,
            noted: None,
            owes_notes: false,
        }
    }

    /// The notes changed too soon after the last time. Call [`View::change`] again, a moment later.
    pub fn owes_notes(&self) -> bool {
        self.owes_notes
    }

    /// The whole picture, for a client that has nothing. One message for each grid, so that none is too
    /// long.
    pub fn picture(&mut self, screen: &Screen, pane: Pane) -> Vec<u8> {
        self.grids = screen.grids_of(self.id, pane.grid);
        self.pane = pane;
        let mut bytes = message(screen.base());
        for id in &self.grids {
            bytes.extend(message(screen.again(*id)));
        }
        self.first_note = screen.talk().first_new();
        self.has = Has::of(screen, self.id, pane, self.draws, self.first_note);
        let mut last = vec![pane.event()];
        last.extend(self.has.events(&Has::default(), screen, false));
        last.push(flush());
        bytes.extend(message(last));
        bytes
    }

    /// What changed. `events`: those of Neovim since the last time, which `screen` has already.
    /// `None`: nothing that this client sees.
    pub fn change(&mut self, screen: &Screen, events: &[Value], pane: Pane) -> Option<Vec<u8>> {
        let grids = screen.grids_of(self.id, pane.grid);
        let had = std::mem::replace(&mut self.grids, grids);
        let stays = |id: u64| had.contains(&id) && self.grids.contains(&id);
        let mut out: Vec<Value> = (events.iter())
            .filter_map(|event| passes(event, stays))
            .collect();
        for gone in had.difference(&self.grids) {
            out.push(event("grid_destroy", vec![(*gone).into()]));
        }
        // Its lines can have come before Neovim said what it is.
        for new in self.grids.difference(&had) {
            out.extend(screen.again(*new));
        }
        if self.pane != pane {
            self.pane = pane;
            out.push(pane.event());
        }
        let mut has = Has::of(screen, self.id, pane, self.draws, self.first_note);
        self.owes_notes = false;
        if has.notes != self.has.notes {
            if self.noted.is_some_and(|at| at.elapsed() < NOTES) {
                has.notes = std::mem::take(&mut self.has.notes);
                self.has.notes = has.notes.clone();
                self.owes_notes = true;
            } else {
                self.noted = Some(Instant::now());
            }
        }
        let news = has.events(&self.has, screen, !out.is_empty());
        self.has = has;
        out.extend(news);
        if out.is_empty() {
            return None;
        }
        out.push(flush());
        Some(message(out))
    }
}

fn message(events: Vec<Value>) -> Vec<u8> {
    rpc::notice("redraw", events)
}

fn flush() -> Value {
    event("flush", vec![])
}

/// An event with those of its calls that are for a grid of this client.
fn passes(event: &Value, has: impl Fn(u64) -> bool) -> Option<Value> {
    let [name, calls @ ..] = event.as_array()?.as_slice() else {
        return None;
    };
    let kind = name.as_str()?;
    let is_of_grid = kind != "grid_cursor_goto"
        && ["grid_", "win_"]
            .iter()
            .any(|begin| kind.starts_with(begin));
    let is_data = ["cmdline_", "wildmenu_", "popupmenu_", "msg_"]
        .iter()
        .any(|begin| kind.starts_with(begin));
    if kind == "flush" || is_data {
        return None;
    }
    if !is_of_grid {
        return Some(event.clone());
    }
    let passes = |call: &&Value| {
        let id = call.as_array().and_then(|args| args.first()?.as_u64());
        id.is_some_and(|id| has(id) || (id == WHOLE && kind == "grid_resize"))
    };
    let calls: Vec<Value> = calls.iter().filter(passes).cloned().collect();
    let is_some = !calls.is_empty();
    is_some.then(|| Value::Array([vec![name.clone()], calls].concat()))
}

/// The picture that a client has. It draws from [`Follower::screen`].
#[derive(Default)]
pub struct Follower {
    reader: Reader,
    screen: Screen,
}

impl Follower {
    /// The next bytes begin a new picture, in the place of this one.
    pub fn begin(&mut self) {
        *self = Follower::default();
    }

    /// Takes over bytes of the stream, cut anywhere. `true`: the picture is whole, so draw it now. An
    /// error is for good: ask for the whole picture again.
    pub fn push(&mut self, bytes: &[u8]) -> io::Result<bool> {
        self.reader.push(bytes);
        let mut is_whole = false;
        for message in self.reader.read()? {
            if let Message::Notice { name, args } = message
                && name == "redraw"
            {
                is_whole = self.screen.redraw(&args);
            }
        }
        Ok(is_whole)
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// See [`Screen::take_scrolled`].
    pub fn take_scrolled(&mut self) -> BTreeMap<u64, i64> {
        self.screen.take_scrolled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{KeysGoTo, Over, Placed};

    fn call(name: &str, args: &[Value]) -> Value {
        event(name, args.to_vec())
    }

    fn line(grid: u64, text: &str) -> Value {
        let cells = text
            .chars()
            .map(|c| Value::Array(vec![c.to_string().into(), 7.into()]));
        let cells = Value::Array(cells.collect());
        call(
            "grid_line",
            &[grid.into(), 0.into(), 0.into(), cells, false.into()],
        )
    }

    fn float(grid: u64, anchor: &str, to: u64, row: f64, z: u64) -> Value {
        let place = [
            grid.into(),
            grid.into(),
            anchor.into(),
            to.into(),
            row.into(),
            2.0.into(),
        ];
        let order = [true.into(), z.into(), 1.into(), 0.into(), 1.into()];
        call("win_float_pos", &[place.as_slice(), &order].concat())
    }

    /// Two panes of one Neovim: windows 2 and 3, each with the grid of the same number.
    #[test]
    fn a_client_has_its_own_window_and_the_floats_and_nothing_else() {
        let mut screen = Screen::default();
        let mut events = Vec::new();
        for (grid, cols, rows) in [(1, 40, 10), (2, 8, 30), (3, 8, 5)] {
            events.push(call(
                "grid_resize",
                &[grid.into(), cols.into(), rows.into()],
            ));
        }
        events.extend([line(2, "own"), line(3, "other")]);
        for grid in [2, 3] {
            events.push(call("win_pos", &[grid.into(), grid.into()]));
        }
        events.push(call("grid_cursor_goto", &[2.into(), 0.into(), 1.into()]));
        screen.redraw(&events);
        let pane = Pane {
            grid: Some(2),
            is_current: true,
            waits: false,
            records: None,
        };
        let (mut view, mut client) = (
            View::new(
                20,
                Draws {
                    command_line: true,
                    messages: true,
                    menu: true,
                },
            ),
            Follower::default(),
        );
        let picture = view.picture(&screen, pane);
        let (one, two) = picture.split_at(picture.len() - 3);
        assert!(!client.push(one).unwrap(), "not whole yet");
        assert!(client.push(two).unwrap());
        assert_eq!(client.screen().grid(2), screen.grid(2));
        assert_eq!(client.screen().grid(3), None);
        assert_eq!(client.screen().keys_go_to(), KeysGoTo::Pane);

        // What only the other pane shows is no news.
        let events = [line(3, "more")];
        screen.redraw(&events);
        assert_eq!(view.change(&screen, &events, pane), None);

        // The lines of a float come before its place. One is on the last row, one on that one, one on
        // the other pane, and one on the whole screen.
        let sizes =
            [4, 5, 6, 7].map(|grid: u64| call("grid_resize", &[grid.into(), 4.into(), 3.into()]));
        let places = [
            float(4, "SW", 2, 29.0, 50),
            float(5, "NW", 4, 1.0, 40),
            float(6, "NW", 3, 0.0, 50),
            float(7, "NW", 1, 900.0, 60),
        ];
        let goto = call("grid_cursor_goto", &[4.into(), 0.into(), 0.into()]);
        let events = [&sizes[..], &[line(4, "up")], &places, &[goto]].concat();
        screen.redraw(&events);
        assert!(
            client
                .push(&view.change(&screen, &events, pane).unwrap())
                .unwrap()
        );
        let picture = client.screen();
        let order: Vec<_> = picture.floats().into_iter().map(|(id, _)| id).collect();
        assert_eq!(order, [5, 4, 7]);
        assert_eq!(picture.grid(4), screen.grid(4));
        assert_eq!(picture.keys_go_to(), KeysGoTo::Float(4));
        let place = |over, row, col| Some(Placed { over, row, col });
        assert_eq!(picture.placed(4), place(Over::Window(2), 26.0, 2.0));
        assert_eq!(picture.placed(5), place(Over::Window(2), 27.0, 4.0));
        assert_eq!(picture.placed(7), place(Over::Area, 0.0, 1.0));

        // One on the whole screen that came while another pane had the keys, such as one in another tab.
        screen.adopt(20, &[20, 30]);
        let place = float(8, "NW", 1, 0.0, 60);
        let size = call("grid_resize", &[8.into(), 4.into(), 3.into()]);
        let events = [size, place.clone()];
        screen.redraw(&events);
        screen.adopt(30, &[20, 30]);
        assert_eq!(view.change(&screen, &events, pane), None);
        // It moves, now that this pane has the keys.
        let events = [place];
        screen.redraw(&events);
        screen.adopt(20, &[20, 30]);
        assert_eq!(view.change(&screen, &events, pane), None);

        // Another window covers the pane.
        let events = [call("grid_destroy", &[4.into()])];
        screen.redraw(&events);
        let covered = Pane {
            grid: Some(3),
            ..pane
        };
        client
            .push(&view.change(&screen, &events, covered).unwrap())
            .unwrap();
        let picture = client.screen();
        assert_eq!((picture.grid(2), picture.grid(4)), (None, None));
        assert_eq!(picture.grid(3), screen.grid(3));
    }
}
