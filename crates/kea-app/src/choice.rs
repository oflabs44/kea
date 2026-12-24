//! The place of a new pane, before anything runs in it: it asks what goes in. It is of this window alone.
//! The server hears of it only when the person has chosen, so nothing starts by itself.

use kea_client::{Direction, PaneId, ProjectId, TabId};
use kea_term::Key;
use rune::{El, ScrollSpec, TextStyle, Tx, col, el, row, text};

use crate::agent::Sign;
use crate::draw::rgb;
use crate::layout::{ROOM, TITLE};
use crate::machine::{At, On};
use crate::order::Did;
use crate::shortcuts::Opens;
use crate::theme::Theme;
use crate::window::{Window, bar, cross};

/// Nobody has read a refusal after so few seconds, so a key until then was meant for the program.
const UNREAD: f64 = 0.5;

/// `No` becomes `Asks` with a split or a new tab. A letter of the list makes it `Starts`, and all that leads
/// elsewhere makes it `No`: Esc, a click, the leader. `Starts` becomes `Asks` again when the server refuses,
/// and `No` with every other end.
pub enum New {
    No,
    Asks(Ask),
    /// The server starts an entry. The keys wait in [`crate::order::Order`].
    Starts {
        at: Place,
        /// The letter of the entry.
        key: char,
        /// The panes that the tab had before. The server shows the new one before it knows if its program
        /// can start, and takes it away again when not.
        had: Vec<PaneId>,
    },
}

/// Where the new pane will be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// On this side of a pane of the shown tab.
    Beside(On<TabId>, On<PaneId>, Direction),
    /// In a new tab of this project.
    Tab(On<ProjectId>),
}

pub struct Ask {
    pub at: Place,
    /// What one typed that chose nothing. While there is some, no letter chooses: the `c` in "echo" must
    /// not start Claude with the rest of the line.
    typed: String,
    /// Why the server started nothing, and when it said so.
    refused: Option<(String, f64)>,
}

/// What a key does here.
#[derive(Debug, PartialEq)]
pub enum Then {
    Stays,
    Closes,
    Starts(char),
}

impl New {
    pub fn at(&self) -> Option<Place> {
        match self {
            New::No => None,
            New::Asks(ask) => Some(ask.at),
            New::Starts { at, .. } => Some(*at),
        }
    }
}

impl Place {
    pub fn machine(self) -> At {
        match self {
            Place::Beside(tab, ..) => tab.machine,
            Place::Tab(project) => project.machine,
        }
    }
}

impl Ask {
    pub fn new(at: Place) -> Ask {
        Ask {
            at,
            typed: String::new(),
            refused: None,
        }
    }

    /// `kept`: what one typed for the program that did not start.
    pub fn again(at: Place, why: String, kept: &[Did], now: f64) -> Ask {
        let mut ask = Ask {
            refused: Some((why, now)),
            ..Ask::new(at)
        };
        for did in kept {
            // Without a list, it only remembers the text.
            ask.hears(did, &[], now);
        }
        ask
    }

    pub fn hears(&mut self, did: &Did, opens: &[Opens], now: f64) -> Then {
        let c = match did {
            Did::Key(key) if *key == Key::ESCAPE => return Then::Closes,
            Did::Key(key) if *key == Key::BACKSPACE => {
                self.typed.pop();
                return Then::Stays;
            }
            Did::Key(key) => key.types(),
            Did::Text(text) => {
                let mut chars = text.chars();
                let c = chars.next().filter(|_| chars.next().is_none());
                if c.is_none() {
                    self.typed.push_str(text);
                }
                c
            }
            // Also one of a single letter: nobody means the list with it.
            Did::Paste(text) => {
                self.typed.push_str(text);
                None
            }
            Did::Chose(_) => None,
        };
        let Some(c) = c else { return Then::Stays };
        // Also with Caps Lock.
        let is_its = |opens: &&Opens| c.to_lowercase().eq([opens.key]);
        match opens.iter().find(is_its) {
            Some(opens) if !self.takes_text(now) => Then::Starts(opens.key),
            _ => {
                self.typed.push(c);
                Then::Stays
            }
        }
    }

    /// Whether the next key goes on with a text, and chooses nothing.
    pub fn takes_text(&self, now: f64) -> bool {
        let is_unread = (self.refused.as_ref()).is_some_and(|(_, since)| now < since + UNREAD);
        !self.typed.is_empty() || is_unread
    }

    /// For the person, under the list.
    fn says(&self) -> impl Iterator<Item = String> {
        let typed = (!self.typed.is_empty()).then(|| {
            let typed: String = self.typed.chars().take(40).collect();
            let typed = typed.replace(char::is_control, " ");
            format!("Nothing opens with “{typed}”. Backspace takes it back.")
        });
        let refused = self.refused.iter().map(|(why, _)| why.clone());
        refused.chain(typed)
    }
}

const ROW: f32 = 28.0;
/// The words begin where those of a terminal do, and the rows reach out to both sides.
const INSIDE: f32 = 6.0;

/// `waits`: what the window says while the program starts slowly. `buttons`: as for the title of a pane.
pub fn view(
    new: &New,
    opens: &[Opens],
    waits: Option<&'static str>,
    height: f32,
    buttons: (f32, f32),
    theme: &Theme,
) -> Option<El> {
    let title = match new.at()? {
        Place::Beside(..) => "New pane",
        Place::Tab(_) => "New tab",
    };
    let (says, chosen): (Vec<String>, _) = match new {
        New::No => return None,
        New::Asks(ask) => (ask.says().collect(), None),
        New::Starts { key, .. } => (waits.map(str::to_owned).into_iter().collect(), Some(*key)),
    };
    let name = text(title).font(theme.strong).color(rgb(theme.ink));
    let close = cross("Close this place".to_owned(), true, theme);
    let bar = bar(buttons, theme)
        .child(name.truncate())
        .child(rune::spacer())
        .child(close.on_press(Window::leave));
    let rows = opens.iter().map(|opens| line(opens, chosen, theme));
    let empty = opens
        .is_empty()
        .then(|| "Nothing can open here yet. Add it to keys.toml, under [[new_pane]].".to_owned());
    let says = empty.into_iter().chain(says).map(|says| {
        let says = text(says)
            .font(theme.font)
            .color(rgb(theme.ink))
            .wrap()
            .w_full();
        el().w_full().px(INSIDE).pt(8.0).child(says)
    });
    let [top, right, _, left] = ROOM;
    let list = col()
        .key("opens")
        .role("menu")
        .label("What opens here")
        .w_full()
        .h((height - TITLE).max(0.0))
        .pt(top - INSIDE)
        .pl(left - INSIDE)
        .pr(right - INSIDE)
        .children(rows)
        .children(says);
    // The text under the list can need two lines or three.
    let list = match opens.len() as f32 * ROW + 100.0 > height - TITLE {
        true => list.scroll(ScrollSpec::default()),
        false => list,
    };
    let place = col().key("new-pane").w_full().h_full().clip_x().clip_y();
    // Over the pane that starts.
    let place = place.fill(rgb(theme.surface));
    // A click here is not for the pane that was there.
    let place = place.on_press(Window::stay);
    Some(place.child(bar).child(list))
}

/// As a line of the hints, with the sign of what it opens.
fn line(opens: &Opens, chosen: Option<char>, theme: &Theme) -> El {
    let key = opens.key;
    let font = TextStyle {
        weight: 600.0,
        line_height: 18.0,
        ..theme.mono
    };
    let written = text(key.to_string()).font(font).color(rgb(theme.active));
    let name = text(opens.name.clone()).font(theme.font);
    let line = row()
        .key(format!("opens-{key}"))
        .role("menuitem")
        .label(opens.name.clone())
        .w_full()
        .h(ROW)
        .px(INSIDE)
        .items_center()
        .radius(6.0)
        .hover_fill(rgb(theme.selected))
        .child(el().w(18.0).child(written))
        .child(Sign::opens(opens.command.as_deref()).view(None, true, theme))
        .child(name.color(rgb(theme.ink)).truncate().ml(8.0))
        .on_press(move |s: &mut Window, tx: &mut Tx| s.open(key, tx));
    match chosen == Some(key) {
        true => line.fill(rgb(theme.selected)),
        false => line,
    }
}
