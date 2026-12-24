//! The place of a new pane, before anything runs in it: it asks what goes in. It is of this window alone.
//! The server hears of it only when the person has chosen, so nothing starts by itself.

use kea_client::{Cause, Direction, PaneId, ProjectId, Refused, TabId};
use kea_term::{Key, Rgb};
use rune::text::measure;
use rune::{El, Icon, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};

use crate::agent::{DOT, Sign};
use crate::draw::rgb;
use crate::layout::TITLE;
use crate::link::plain;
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
    fn says(&self) -> impl Iterator<Item = Says> {
        let typed = (!self.typed.is_empty()).then(|| {
            let typed: String = self.typed.chars().take(40).collect();
            Says::Typed(typed.replace(char::is_control, " "))
        });
        let refused = self.refused.iter().map(|(why, _)| Says::Wrong(why.clone()));
        refused.chain(typed)
    }
}

/// Why this entry did not start. `elsewhere`: the name of its machine, when it is another one.
pub fn why(entry: &Opens, refused: &Refused, elsewhere: Option<&str>) -> String {
    match (refused.cause, entry.command.as_deref()) {
        (Some(Cause::NotFound), Some([program, ..])) => {
            let machine = elsewhere.unwrap_or("this machine");
            format!("'{program}' was not found on {machine}.")
        }
        _ => format!("{} did not start: {}", entry.name, plain(&refused.why)),
    }
}

/// What stands under the list.
pub enum Says {
    /// What went wrong, with the red dot of the footer.
    Wrong(String),
    /// This was typed, and nothing opens with it.
    Typed(String),
    Note(String),
}

/// All that the picture of the choice needs. It knows nothing of where the new pane will be, or if there is
/// one already.
pub struct Shown<'a> {
    pub title: &'static str,
    /// The button at the right end of the title.
    pub close: El,
    pub opens: &'a [Opens],
    /// The letter of the entry that starts now.
    pub chosen: Option<char>,
    pub says: Vec<Says>,
    /// Of all, with the title.
    pub size: (f32, f32),
    /// As for the title of a pane.
    pub buttons: (f32, f32),
}

/// Of the design (`docs/design/app.js`).
static PLUS: Icon = Icon::svg(
    "plus",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M8 2.5v11M2.5 8h11"/></svg>"#,
);

const QUESTION: &str = "What do you want here?";
/// The widest list, and its least room to the edges of the place.
const WIDTH: f32 = 400.0;
const MARGIN: f32 = 20.0;
const ROW: f32 = 34.0;
/// From the edge of a row to its letter. The words above and below begin there too.
const INSIDE: f32 = 10.0;
/// Between the parts of a row.
const GAP: f32 = 10.0;
/// Under the question, and above what stands under the list.
const UNDER: f32 = 10.0;
const ABOVE: f32 = 14.0;
/// From the dot to its text, as in the footer.
const BESIDE: f32 = 8.0;

/// The place of the new pane in this window. `waits`: what the window says while the program starts slowly.
pub fn view(
    new: &New,
    opens: &[Opens],
    waits: Option<&'static str>,
    size: (f32, f32),
    buttons: (f32, f32),
    theme: &Theme,
) -> Option<El> {
    let title = match new.at()? {
        Place::Beside(..) => "New pane",
        Place::Tab(_) => "New tab",
    };
    let (says, chosen) = match new {
        New::No => return None,
        New::Asks(ask) => (ask.says().collect(), None),
        New::Starts { key, .. } => {
            let waits = waits.map(|waits| Says::Note(waits.to_owned()));
            (waits.into_iter().collect(), Some(*key))
        }
    };
    let close = cross("Close this place".to_owned(), true, theme).on_press(Window::leave);
    let shown = Shown {
        title,
        close,
        opens,
        chosen,
        says,
        size,
        buttons,
    };
    // A click here is not for the pane that was there.
    Some(show(shown, theme).key("new-pane").on_press(Window::stay))
}

/// The title with its plus, and in the middle under it the question, the rows, and what is to say.
pub fn show(shown: Shown, theme: &Theme) -> El {
    let Shown {
        title,
        close,
        opens,
        chosen,
        mut says,
        size: (w, h),
        buttons,
    } = shown;
    // Nothing can be chosen, so nothing is asked.
    if opens.is_empty() && chosen.is_none() {
        let how = "Nothing can open here yet. Add it to keys.toml, under [[new_pane]].";
        says = vec![Says::Note(how.to_owned())];
    }
    let sign = icon(&PLUS, 16.0).color(rgb(theme.ink));
    let name = text(title).font(theme.strong).color(rgb(theme.ink));
    let bar = bar(buttons, theme)
        .child(el().size(20.0, 20.0).center().child(sign))
        .child(name.truncate().ml(8.0))
        .child(rune::spacer())
        .child(close);

    let width = (w - 2.0 * MARGIN).clamp(0.0, WIDTH);
    let mut parts = Vec::new();
    let mut tall = 0.0;
    if !opens.is_empty() {
        let font = TextStyle {
            line_height: 20.0,
            ..TextStyle::new(15.0, 600.0).family(theme.strong.family)
        };
        let (question, height) = words(QUESTION.to_owned(), font, theme.ink, width - 2.0 * INSIDE);
        parts.push(question.mx(INSIDE).mb(UNDER));
        tall += height + UNDER + opens.len() as f32 * ROW;
    }
    parts.extend((opens.iter()).map(|opens| line(opens, chosen, theme).w(width)));
    let has_message = !says.is_empty();
    for says in says {
        let (says, height) = under(says, width - 2.0 * INSIDE, theme);
        parts.push(says.mx(INSIDE).mt(ABOVE));
        tall += ABOVE + height;
    }
    let room = (h - TITLE).max(0.0);
    let list = col()
        .key("opens")
        .role("menu")
        .label(QUESTION)
        .w_full()
        .h(room)
        .pl(((w - width) / 2.0).floor())
        .pt(((room - tall) / 2.0).floor().max(MARGIN));
    let list = match tall + 2.0 * MARGIN <= room {
        true => list.children(parts),
        // With an area that scrolls, Rune draws the whole window again for each key.
        false => list
            .key(if has_message { "opens-says" } else { "opens" })
            // It begins at its end when something stands there, else nobody sees why nothing opened.
            .scroll(ScrollSpec {
                stick_bottom: has_message,
            })
            .children(parts)
            .child(el().h(MARGIN)),
    };
    let place = col().w_full().h_full().clip_x().clip_y();
    // Over the pane that starts.
    place.fill(rgb(theme.surface)).child(bar).child(list)
}

/// Text in as many lines as it needs, and how high that is.
fn words(says: String, font: TextStyle, color: Rgb, width: f32) -> (El, f32) {
    let width = width.max(0.0);
    let height = measure(&says, &[], font, Some(width)).1;
    let says = text(says).font(font).color(rgb(color)).wrap().w(width);
    (says, height)
}

fn under(says: Says, width: f32, theme: &Theme) -> (El, f32) {
    match says {
        Says::Note(says) => words(says, theme.font, theme.quiet, width),
        Says::Typed(typed) => {
            let says = format!("Nothing opens with “{typed}”. Backspace takes it back.");
            words(says, theme.font, theme.quiet, width)
        }
        Says::Wrong(says) => {
            let (says, height) = words(says, theme.font, theme.quiet, width - DOT - BESIDE);
            let dot = el()
                .size(DOT, DOT)
                .radius(DOT / 2.0)
                .fill(rgb(theme.failed));
            // In the middle of the first line.
            let dot = dot.mt((theme.font.line_height - DOT) / 2.0);
            (
                row().gap(BESIDE).child(dot).child(says.role("alert")),
                height,
            )
        }
    }
}

/// One thing that can open. All of it can be clicked.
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
        .h(ROW)
        .px(INSIDE)
        .gap(GAP)
        .items_center()
        .radius(6.0)
        .hover_fill(rgb(theme.selected))
        .child(el().w(16.0).child(written))
        .child(Sign::opens(opens.command.as_deref()).view(None, true, theme))
        .child(name.color(rgb(theme.ink)).truncate())
        .on_press(move |s: &mut Window, tx: &mut Tx| s.open(key, tx));
    match chosen == Some(key) {
        true => line.fill(rgb(theme.selected)),
        false => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_client::Reason;

    #[test]
    fn a_program_that_is_not_there_is_named_and_any_other_reason_is_said() {
        let entry = |command: Option<&str>| Opens {
            key: 'c',
            name: "Claude".to_owned(),
            command: command.map(|command| vec![command.to_owned(), "--resume".to_owned()]),
        };
        let refused = |cause| Refused {
            id: None,
            reason: Reason::Command,
            cause,
            why: "the command cannot be started: no".to_owned(),
        };
        let missing = refused(Some(Cause::NotFound));
        let claude = entry(Some("claude"));
        let here = "'claude' was not found on this machine.";
        assert_eq!(why(&claude, &missing, None), here);
        assert_eq!(
            why(&claude, &missing, Some("pc")),
            "'claude' was not found on pc."
        );
        // An older server does not say it, and the shell of the person has no name here.
        let other = "Claude did not start: the command cannot be started: no";
        assert_eq!(why(&claude, &refused(None), None), other);
        assert_eq!(why(&entry(None), &missing, None), other);
    }
}
