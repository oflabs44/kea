//! An empty pane: it asks what goes in, and nothing starts before the person has chosen.

use kea_client::{Cause, PaneId, Reason, Refused};
use kea_term::{Key, Rgb};
use rune::text::measure;
use rune::{El, Icon, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};

use crate::agent::{DOT, Sign};
use crate::draw::rgb;
use crate::files::FOLDER;
use crate::layout::TITLE;
use crate::link::plain;
use crate::machine::{At, On};
use crate::order::Did;
use crate::shortcuts::Opens;
use crate::theme::{ROUND_ROW, Theme};
use crate::window::{Window, bar};

/// Nobody has read what a pane says after so few seconds, so a key until then was meant for something else.
pub const UNREAD: f64 = 0.5;

/// The empty pane that has the keys. The other ones only show the list.
pub struct Empty {
    pub pane: On<PaneId>,
    pub does: Does,
}

/// `Unasked` becomes `Asks` with a key, which is dropped, or when the person goes to the pane. A letter of the
/// list makes `Asks` to `Starts`, and any other text makes it `Typed`, until all of it is taken back. `Starts`
/// becomes `Asks` when the program did not start. `Taken` ends with the first key after a pause.
/// When another pane gets the keys, all of this is forgotten.
pub enum Does {
    /// The keys came here by themselves, because the pane or the tab that had them went. The next key was
    /// meant for that one.
    Unasked,
    /// A letter of the list chooses.
    Asks(Asks),
    /// One typed what chose nothing. No letter chooses now: the `c` in "echo" must not start Claude with the
    /// rest of the line. Each part is a key or a whole paste.
    Typed { parts: Vec<String>, before: Asks },
    /// The server starts the entry with this letter. The keys wait in [`crate::order::Order`].
    Starts { key: char },
    /// Somebody else started a program here. Who still types for the list does not mean that program.
    Taken { since: f64 },
}

/// Why the pane asks, and since when.
#[derive(Clone)]
pub struct Asks {
    why: Why,
    since: f64,
}

#[derive(Clone)]
enum Why {
    /// The person went to the pane.
    Went,
    /// A key was dropped.
    Dropped,
    /// Something went wrong, and the pane says this.
    Told(String),
}

impl Asks {
    fn is_unread(&self, now: f64) -> bool {
        !matches!(self.why, Why::Went) && now < self.since + UNREAD
    }
}

impl Does {
    /// The person went to this pane.
    pub fn went(&mut self, now: f64) {
        if let Does::Unasked
        | Does::Asks(Asks {
            why: Why::Dropped, ..
        }) = self
        {
            let why = Why::Went;
            *self = Does::Asks(Asks { why, since: now });
        }
    }

    /// The pane says what went wrong.
    pub fn told(&mut self, says: String, now: f64) {
        let why = Why::Told(says);
        let asks = Asks { why, since: now };
        match self {
            Does::Typed { before, .. } => *before = asks,
            _ => *self = Does::Asks(asks),
        }
    }

    /// Gives the letter of the entry to start.
    pub fn hears(&mut self, did: &Did, opens: &[Opens], now: f64) -> Option<char> {
        let (parts, before) = match self {
            Does::Unasked => {
                let why = Why::Dropped;
                *self = Does::Asks(Asks { why, since: now });
                return None;
            }
            Does::Starts { .. } | Does::Taken { .. } => return None,
            Does::Asks(asks) => (Vec::new(), asks.clone()),
            Does::Typed { parts, before } => (std::mem::take(parts), before.clone()),
        };
        let takes_text = !parts.is_empty() || before.is_unread(now);
        let mut parts = parts;
        match did {
            Did::Key(key) if *key == Key::ESCAPE => parts.clear(),
            Did::Key(key) if *key == Key::BACKSPACE => drop(parts.pop()),
            // Also a paste of a single letter: nobody means the list with it.
            Did::Paste(text) => parts.push(text.clone()),
            Did::Chose(_) => {}
            Did::Key(_) | Did::Text(_) => {
                let typed = match did {
                    Did::Key(key) => key.types().map(String::from),
                    Did::Text(text) => Some(text.clone()),
                    Did::Paste(_) | Did::Chose(_) => None,
                };
                // Also with Caps Lock.
                let is_its = |opens: &&Opens| {
                    let typed = typed.as_ref().map(|typed| typed.to_lowercase());
                    typed.is_some_and(|typed| typed.chars().eq([opens.key]))
                };
                if let Some(opens) = opens.iter().find(is_its).filter(|_| !takes_text) {
                    return Some(opens.key);
                }
                parts.extend(typed);
            }
        }
        *self = match parts.is_empty() {
            true => Does::Asks(before),
            false => Does::Typed { parts, before },
        };
        None
    }

    /// Whether the next key goes on with a text, and chooses nothing.
    pub fn takes_text(&self, now: f64) -> bool {
        match self {
            Does::Asks(asks) => asks.is_unread(now),
            Does::Unasked | Does::Typed { .. } | Does::Starts { .. } | Does::Taken { .. } => true,
        }
    }

    /// For the person, under the list. `waits`: what the window says while the program starts slowly.
    pub fn says(&self, waits: Option<&'static str>) -> Vec<Says> {
        let told = |asks: &Asks| match &asks.why {
            Why::Told(says) => Some(Says::Wrong(says.clone())),
            Why::Went | Why::Dropped => None,
        };
        let waits = waits.map(|waits| Says::Note(waits.to_owned()));
        let (first, then) = match self {
            Does::Asks(asks) => (told(asks), waits),
            Does::Typed { parts, before } => {
                let typed = parts.concat().replace(char::is_control, " ");
                // The end, so that one sees what Backspace does.
                let more = typed.chars().count().saturating_sub(MOST);
                let end: String = typed.chars().skip(more).collect();
                let dots = if more > 0 { "…" } else { "" };
                (told(before), Some(Says::Typed(format!("{dots}{end}"))))
            }
            Does::Unasked | Does::Starts { .. } | Does::Taken { .. } => (None, waits),
        };
        first.into_iter().chain(then).collect()
    }
}

/// So many characters of a wrong text show.
const MOST: usize = 40;

/// Why this entry did not start. `elsewhere`: the name of its machine, when it is another one.
pub fn why(entry: &Opens, refused: &Refused, elsewhere: Option<&str>) -> String {
    match (refused.cause, entry.program()) {
        (Some(Cause::NotFound), Some([program, ..])) => {
            let machine = elsewhere.unwrap_or("this machine");
            format!("'{program}' was not found on {machine}.")
        }
        // An older server cannot start a program in a pane that is already there.
        _ if refused.reason == Reason::UnknownCommand => {
            let machine = elsewhere.unwrap_or("this machine");
            format!(
                "{} did not start: the Kea on {machine} needs an update.",
                entry.name
            )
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

/// All that the picture of an empty pane needs.
pub struct Shown<'a> {
    pub pane: On<PaneId>,
    /// The pane has the keys, and a letter chooses. The others are quieter, as a terminal without the keys is.
    pub is_active: bool,
    /// The button at the right end of the title.
    pub close: El,
    /// After the title.
    pub zoomed: Option<El>,
    pub opens: &'a [Opens],
    /// The letter of the entry that starts now.
    pub chosen: Option<char>,
    pub says: Vec<Says>,
    /// Of all, with the title.
    pub size: (f32, f32),
    /// As for the title of a pane.
    pub buttons: (f32, f32),
}

/// Of an empty pane, wherever Kea names it.
pub const NAME: &str = "New pane";
/// How strong a pane without the keys shows.
pub const QUIET: f32 = 0.8;
static ENTER: Icon = Icon::svg(
    "enter",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M13 3.5v5H3.5M6.5 5.5l-3 3 3 3"/></svg>"#,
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

/// The title with its plus, in the middle under it the question and the rows, and under them what is to say.
pub fn show(shown: Shown, theme: &Theme) -> El {
    let Shown {
        pane,
        is_active,
        close,
        zoomed,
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
    let (font, color) = match is_active {
        true => (theme.strong, theme.ink),
        false => (theme.font, theme.quiet),
    };
    let sign = Sign::Empty.view(None, is_active, theme);
    let name = text(NAME).font(font).color(rgb(color));
    let bar = bar(buttons, theme)
        .child(sign)
        .child(name.truncate().ml(8.0))
        .children(zoomed)
        .child(rune::spacer())
        .child(close);

    let width = (w - 2.0 * MARGIN).clamp(0.0, WIDTH);
    let mut parts = Vec::new();
    let mut tall = 0.0;
    if !opens.is_empty() {
        let (question, height) = words(
            QUESTION.to_owned(),
            theme.question,
            theme.ink,
            width - 2.0 * INSIDE,
        );
        parts.push(question.mx(INSIDE).mb(UNDER));
        tall += height + UNDER + opens.len() as f32 * ROW;
    }
    parts.extend((opens.iter()).map(|opens| line(pane, opens, chosen, theme).w(width)));
    let rows = tall;
    let has_message = !says.is_empty();
    for says in says {
        let (says, height) = under(says, width - 2.0 * INSIDE, theme);
        parts.push(says.mx(INSIDE).mt(ABOVE));
        tall += ABOVE + height;
    }
    let room = (h - TITLE).max(0.0);
    // The rows stand in the middle as if nothing stood under them: what one is about to click does not move
    // when a message comes. They go up only as far as the message needs.
    let still = if opens.is_empty() { tall } else { rows };
    let top = ((room - still) / 2.0).min(room - tall - MARGIN);
    let list = col()
        .key("opens")
        .role("menu")
        .label(QUESTION)
        .w_full()
        .h(room)
        .pl(((w - width) / 2.0).floor())
        .pt(top.floor().max(MARGIN));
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
    let list = list.opacity(if is_active { 1.0 } else { QUIET });
    let place = col().key("choice").w_full().h_full().clip_x().clip_y();
    place.child(bar).child(list)
}

/// The window without a project: what it says, and the one row that opens a folder of this machine. `name`: of the
/// machine, when the window has several. `has_keys`: nothing is over it, so Enter takes the row. `size`: of the place.
pub fn start(
    machine: At,
    name: Option<&str>,
    has_keys: bool,
    (w, h): (f32, f32),
    theme: &Theme,
) -> El {
    let width = (w - 2.0 * MARGIN).clamp(0.0, WIDTH);
    let says = match name {
        Some(name) => format!("No project on {name} yet"),
        None => "No project yet".to_owned(),
    };
    let (says, height) = words(says, theme.question, theme.ink, width - 2.0 * INSIDE);
    let opens = "Open a folder";
    let line = entry(
        icon(&ENTER, 16.0).color(rgb(theme.active)),
        el().size(20.0, 20.0).center().child(icon(&FOLDER, 16.0)),
        opens,
        theme,
    );
    let line = line
        .key("open-folder")
        .role("button")
        .w(width)
        .on_press(move |s: &mut Window, tx: &mut Tx| s.open_folder(machine, tx));
    let line = match has_keys {
        true => line.fill(rgb(theme.selected)),
        false => line,
    };
    let top = ((h - height - UNDER - ROW) / 2.0).floor().max(MARGIN);
    col()
        .w_full()
        .h_full()
        .pl(((w - width) / 2.0).floor())
        .pt(top)
        .child(says.mx(INSIDE).mb(UNDER))
        .child(line)
}

/// A row of the list: the key, a sign, and what it opens.
fn entry(key: El, sign: El, name: &str, theme: &Theme) -> El {
    let written = text(name.to_owned()).font(theme.font);
    row()
        .label(name.to_owned())
        .h(ROW)
        .px(INSIDE)
        .gap(GAP)
        .items_center()
        .radius(ROUND_ROW)
        .hover_fill(rgb(theme.selected))
        .child(el().w(16.0).child(key))
        .child(sign)
        .child(written.color(rgb(theme.ink)).truncate())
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
fn line(pane: On<PaneId>, opens: &Opens, chosen: Option<char>, theme: &Theme) -> El {
    let key = opens.key;
    let written = text(key.to_string())
        .font(theme.key)
        .color(rgb(theme.active));
    let sign = Sign::opens(&opens.runs).view(None, true, theme);
    let line = entry(written, sign, &opens.name, theme)
        .key(format!("opens-{key}"))
        .role("menuitem")
        .on_press(move |s: &mut Window, tx: &mut Tx| s.pick_in(pane, key, tx));
    match chosen == Some(key) {
        true => line.fill(rgb(theme.selected)),
        false => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::Runs;

    #[test]
    fn a_program_that_is_not_there_is_named_and_any_other_reason_is_said() {
        let entry = |command: Option<&str>| Opens {
            key: 'c',
            name: "Claude".to_owned(),
            runs: command.map_or(Runs::Shell, |command| {
                Runs::Program(vec![command.to_owned(), "--resume".to_owned()])
            }),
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
