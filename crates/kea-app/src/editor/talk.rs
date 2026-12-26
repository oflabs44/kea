//! What Neovim says and asks, as Kea draws it: notes as cards in the bottom right corner of the pane, and one form for every
//! question. The form has the lines of the panel (`panel.rs`), so that all of them look the same. The window has such cards
//! too, for what no pane can say.

use kea_nvim::talk::{Answer, Level, Note, Notes, Question, Says};
use kea_term::Rgb;
use rune::text::{RichLayoutOptions, advance, measure_with};
use rune::{Cursor, El, ScrollSpec, TextStyle, Tx, WheelEvent, col, el, row, text};

use super::card::EDGE;
use super::gutter;
use super::look::{Look, Mark};
use crate::command::Action;
use crate::draw::{AROUND, floating, rgb};
use crate::layout::{self, LINE, Rect, SIGN, STEP, TITLE};
use crate::machine::On;
use crate::notices::Sent;
use crate::order::Did;
use crate::panel::{Choice, LINE_HEIGHT, step};
use crate::shortcuts::InList;
use crate::theme::Theme;
use crate::window::{Window, cross};
use kea_client::PaneId;

/// What somebody types so soon after a question opened, in seconds, is no answer: nobody has read it yet.
const UNREAD: f64 = 0.4;
/// An answer that Neovim did not take after so many seconds is lost, and one can give another.
const LOST: f64 = 1.0;
/// Between two matches of `:s///c` there is no question for a moment, and the form stays.
const BETWEEN: f64 = 0.1;

/// The question that is open.
pub struct Asked {
    pub question: Question,
    /// The choice that Enter takes.
    pub at: usize,
    /// The row of the pane that one must see: that of the match, or that of the cursor.
    pub row: Option<usize>,
    state: State,
}

/// `Unread` becomes `Read` with the first key after [`UNREAD`]. An answer makes it `Answered`, and that ends with the
/// question. The next match of the same `:s///c` begins with `Read`, because one answers those fast.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Unread { since: f64 },
    Read,
    Answered { since: f64 },
}

/// What becomes of a key.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// It is for Neovim.
    Passes,
    Nothing,
    /// One of the choices, or none of them.
    Answers(Option<usize>),
}

pub fn is_replace(question: &Question) -> bool {
    matches!(
        question.answer,
        Answer::Choice {
            is_replace: true,
            ..
        }
    )
}

impl Asked {
    /// The question after this picture. `row`: see [`Asked::row`].
    pub fn next(
        before: Option<Asked>,
        question: Option<Question>,
        row: Option<usize>,
        now: f64,
    ) -> Option<Asked> {
        let Some(question) = question else {
            return before.filter(|before| before.stays(now));
        };
        let state = match before {
            Some(before) if before.question.number == question.number => {
                return Some(Asked { question, ..before });
            }
            Some(Asked {
                question: before,
                state: State::Answered { .. },
                ..
            }) if is_replace(&before) && is_replace(&question) => State::Read,
            _ => State::Unread { since: now },
        };
        let at = match question.answer {
            Answer::Choice { first, .. } => first,
            Answer::Text { .. } => 0,
        };
        Some(Asked {
            question,
            at,
            row,
            state,
        })
    }

    /// Until when it stays without a question of Neovim.
    pub fn until(&self) -> Option<f64> {
        match self.state {
            State::Answered { since } if is_replace(&self.question) => Some(since + BETWEEN),
            _ => None,
        }
    }

    fn stays(&self, now: f64) -> bool {
        self.until().is_some_and(|until| now < until)
    }

    fn count(&self) -> usize {
        match &self.question.answer {
            Answer::Choice { choices, .. } => choices.len(),
            Answer::Text { .. } => 0,
        }
    }

    /// Whether a key that somebody still holds does nothing here.
    pub fn ignores_repeats(&self) -> bool {
        self.count() > 0 || self.state != State::Read
    }

    fn answers(&mut self, choice: Option<usize>, now: f64) -> Heard {
        self.state = State::Answered { since: now };
        Heard::Answers(choice)
    }

    /// Somebody clicked this choice.
    pub fn picks(&mut self, at: usize, now: f64) -> Heard {
        match self.state {
            State::Unread { since } if now < since + UNREAD => Heard::Nothing,
            State::Answered { since } if now < since + LOST => Heard::Nothing,
            _ => self.answers(Some(at), now),
        }
    }

    /// `does`: what the key does in a list.
    pub fn hears(&mut self, did: &Did, does: Option<InList>, now: f64) -> Heard {
        // One that types a character can be the letter of an answer, also of one that nobody has read yet.
        let types = !matches!(did, Did::Key(key) if key.types().is_none());
        match self.state {
            State::Answered { since } if now < since + LOST => return Heard::Nothing,
            State::Unread { since } if now < since + UNREAD => {
                // One can leave it at once, or look around.
                let is_safe =
                    does.is_some_and(|does| does == InList::Close || does.steps().is_some());
                if types || !is_safe {
                    return Heard::Nothing;
                }
            }
            State::Unread { .. } | State::Read | State::Answered { .. } => self.state = State::Read,
        }
        let Answer::Choice { choices, .. } = &self.question.answer else {
            return Heard::Passes;
        };
        let typed = match did {
            Did::Text(text) => text.to_lowercase(),
            Did::Key(key) => key.to_string().to_lowercase(),
            Did::Paste(_) | Did::Chose(_) => return Heard::Nothing,
        };
        let typed = match typed.strip_prefix("shift+").unwrap_or(&typed) {
            " " => "space",
            typed => typed,
        };
        let at = choices.iter().position(|one| one.key == typed);
        let Some(at) = at else {
            let last = choices.len().saturating_sub(1);
            return match (does, does.and_then(InList::steps)) {
                (None, _) => Heard::Nothing,
                (_, Some(by)) => {
                    self.at = step(self.at, by, last);
                    Heard::Nothing
                }
                (Some(InList::Close), _) => self.answers(None, now),
                (Some(_), None) => self.answers(Some(self.at), now),
            };
        };
        // `1` of 12 can be the begin of another one, so Enter takes it.
        let is_begin = |key: &str| key.len() > typed.len() && key.starts_with(typed);
        match choices.iter().any(|one| is_begin(&one.key)) && typed != "space" {
            true => {
                self.at = at;
                Heard::Nothing
            }
            false => self.answers(Some(at), now),
        }
    }
}

/// How long the cards stay after the last note, in seconds.
fn stays(level: Level) -> f64 {
    match level {
        Level::Progress => 0.0,
        Level::Info => 4.0,
        Level::Warning => 6.0,
        Level::Error => 10.0,
    }
}
/// So long after the mouse left it, or after what covered it went.
const AFTER: f64 = 2.0;

/// The cards of a pane have one time, so that nothing moves when one of them gets old. `Closed` becomes `Open` with a new
/// note, `Open` becomes `Held` under the mouse, and its time closes it. A card that somebody opened stops the time.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Stay {
    #[default]
    Closed,
    /// It has the notes from this number on.
    Open {
        first: u64,
        until: f64,
    },
    Held {
        first: u64,
    },
}

/// How a note looks. A click makes a `Folded` one `Open`, and only one of a pane is. The cross or Escape folds it again.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Card {
    /// It has only its title.
    Small,
    /// A head, a body, and the buttons.
    Folded,
    /// The same with its details.
    Open,
}

/// Where at the right of the pane the cards stand. They go to the other end only when they would cover the line with the cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum End {
    #[default]
    Bottom,
    Top,
}

#[derive(Default)]
pub struct Said {
    notes: Notes,
    /// What Kea itself says. It is the last one.
    own: Option<Note>,
    stay: Stay,
    end: End,
    /// The one that the person opened. It is there until they fold it, also when it is an old one from the list.
    open: Option<Note>,
    /// The numbers of those that the person closed.
    closed: Vec<u64>,
    /// The same of those that the server says are closed or done, such as when the pane comes back.
    pub over: Vec<u64>,
    /// Those of the server that have their card here.
    sent: Vec<Sent>,
}

/// So many are on the screen, and the list has the others.
const MOST_CARDS: usize = 3;
const MOST_LINES: usize = 3;
/// A card with more than a title is as wide as this, and a small one at most.
const WIDE: f32 = 420.0;
/// Between two cards.
const BETWEEN_CARDS: f32 = 6.0;
/// From the edge of a card to its words, and above and below them.
const SIDE: f32 = layout::EDGE;
const ABOVE: f32 = 12.0;
/// The place of a sign, and the room after it.
const GAP: f32 = STEP;
/// Between the title and the text.
const UNDER_TITLE: f32 = 6.0;
/// The most room for the name of the one who says it.
const WHO: f32 = 130.0;
/// The row of the buttons, and around the words of one.
const FOOT: f32 = 36.0;
const BUTTON: f32 = 8.0;

impl Said {
    pub fn take(&mut self, notes: Notes, now: f64) {
        let is_new = |note: &&Note| {
            let has_time = note.level > Level::Progress && note.offer.is_none();
            has_time && !self.notes.0.contains(note)
        };
        let new: Vec<_> = notes.0.iter().filter(is_new).collect();
        if let Some(from) = new.first().map(|note| note.number) {
            let last = new.iter().map(|note| now + stays(note.level));
            let last = last.fold(0.0, f64::max);
            self.opens(from, last);
        }
        // The list of messages is open now, and has them all.
        let has_no_time = |note: &Note| note.level == Level::Progress || note.offer.is_some();
        if self.own.is_none() && notes.0.iter().all(has_no_time) {
            self.stay = Stay::Closed;
        }
        let is_there = |number: &u64| notes.0.iter().any(|note| note.number == *number);
        self.closed.retain(is_there);
        self.notes = notes;
    }

    /// `new`: the number of the first note that is new, or the highest one while nobody knows it.
    fn opens(&mut self, new: u64, last: f64) {
        self.stay = match self.stay {
            Stay::Closed => {
                if self.open.is_none() {
                    self.end = End::Bottom;
                }
                Stay::Open {
                    first: new,
                    until: last,
                }
            }
            Stay::Open { first, until } => Stay::Open {
                first: first.min(new),
                until: until.max(last),
            },
            Stay::Held { first } => Stay::Held {
                first: first.min(new),
            },
        };
    }

    /// These have their card here. `is_own`: no Neovim says something in this pane, so they are all that it has.
    pub fn send(&mut self, sent: Vec<Sent>, is_own: bool, now: f64) {
        if self.sent == sent {
            return;
        }
        if is_own {
            self.take(Notes(sent.iter().map(Sent::note).collect()), now);
        }
        // Its details came, or it is gone.
        if let Some(open) = &self.open
            && self.sent(open.number).is_some()
        {
            let new = sent.iter().find(|one| one.id.id == open.number);
            self.open = new.map(Sent::note);
        }
        self.sent = sent;
    }

    pub fn sent(&self, number: u64) -> Option<&Sent> {
        self.sent.iter().find(|one| one.id.id == number)
    }

    /// What went wrong in Kea itself. It takes the place of the one before.
    pub fn tell(&mut self, text: &str, now: f64) {
        let last = self
            .notes
            .0
            .iter()
            .rfind(|note| note.level > Level::Progress);
        let after = last.map_or(u64::MAX, |note| note.number + 1);
        self.own = Some(Note {
            number: 0,
            level: Level::Error,
            says: Says::of(text),
            times: 1,
            offer: None,
        });
        self.opens(after, now + stays(Level::Error));
    }

    /// Somebody typed, so what went wrong is over. The notes stay. True: there was something.
    pub fn typed(&mut self) -> bool {
        self.own.take().is_some()
    }

    /// What a language server does now.
    pub fn progress(&self) -> Option<&str> {
        let mut notes = self.notes.0.iter();
        let note = notes.find(|note| note.level == Level::Progress);
        note.map(|note| &note.says.title[..])
    }

    /// Whether it closed, and when it does. `is_covered`: something else is open in the pane, and one does not see it.
    pub fn look(&mut self, is_covered: bool, now: f64) -> (bool, Option<f64>) {
        let Stay::Open { first, until } = self.stay else {
            return (false, None);
        };
        if is_covered || self.open.is_some() {
            let until = until.max(now + AFTER);
            self.stay = Stay::Open { first, until };
            return (false, None);
        }
        if now >= until {
            self.close();
            return (true, None);
        }
        (false, Some(until))
    }

    /// Neovim said these.
    pub fn notes(&self) -> &Notes {
        &self.notes
    }

    pub fn shows(&self, number: u64) -> bool {
        self.shown().0.iter().any(|note| note.number == number)
    }

    /// The offers stay.
    pub fn close(&mut self) {
        (self.stay, self.own, self.open) = (Stay::Closed, None, None);
    }

    /// The person closed the note with this number.
    pub fn dismiss(&mut self, number: u64) {
        self.open.take_if(|open| open.number == number);
        match &self.own {
            Some(own) if own.number == number => self.own = None,
            _ => self.closed.push(number),
        }
    }

    /// Shows all of this note, also of one that went away.
    pub fn open(&mut self, note: Note) {
        self.open = Some(note);
    }

    /// True: one was open.
    pub fn fold(&mut self) -> bool {
        self.open.take().is_some()
    }

    /// The one with this number that has a card now.
    pub fn find(&self, number: u64) -> Option<&Note> {
        let shown = self.shown().0;
        shown.into_iter().find(|note| note.number == number)
    }

    pub fn hover(&mut self, is_there: bool, now: f64) {
        self.stay = match self.stay {
            Stay::Open { first, .. } if is_there => Stay::Held { first },
            Stay::Held { first } if !is_there => Stay::Open {
                first,
                until: now + AFTER,
            },
            stay => stay,
        };
    }

    fn is_open(&self, note: &Note) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.number == note.number)
    }

    fn card(&self, note: &Note) -> Card {
        let is_small = note.says.is_only_title() && note.offer.is_none();
        match is_small && self.sent(note.number).is_none() {
            _ if self.is_open(note) => Card::Open,
            true => Card::Small,
            false => Card::Folded,
        }
    }

    /// Those with a card, the newest at the end, and how many more there are.
    fn shown(&self) -> (Vec<&Note>, usize) {
        let first = match self.stay {
            Stay::Open { first, .. } | Stay::Held { first } => first,
            Stay::Closed => u64::MAX,
        };
        let new = self.notes.0.iter().filter(|note| note.number >= first);
        let last = new
            .clone()
            .next_back()
            .map_or(first, |note| note.number + 1);
        let missed = (last - first).saturating_sub(new.count() as u64) as usize;
        let notes = self.notes.0.iter().filter(|note| {
            let is_there = note.offer.is_some() || note.number >= first;
            let mut closed = self.closed.iter().chain(&self.over);
            let is_closed = closed.any(|number| *number == note.number);
            note.level > Level::Progress && (self.is_open(note) || is_there && !is_closed)
        });
        let mut all: Vec<_> = notes.chain(&self.own).collect();
        if let Some(open) = &self.open
            && !all.iter().any(|note| self.is_open(note))
        {
            let at = all.iter().position(|note| note.number > open.number);
            all.insert(at.unwrap_or(all.len()), open);
        }
        let more = all.len().saturating_sub(MOST_CARDS);
        (0..more).for_each(|_| self.leave_out(&mut all));
        (all, missed + more)
    }

    /// The oldest that is not open.
    fn leave_out(&self, notes: &mut Vec<&Note>) {
        let oldest = notes.iter().position(|note| !self.is_open(note));
        oldest.map(|at| notes.remove(at));
    }

    /// About where the cards are in a pane that ends in the corner of a window with this size.
    pub fn place(&self, (w, height): (f32, f32)) -> Option<Rect> {
        let y = match self.end {
            End::Bottom => height - 2.0 * TITLE,
            End::Top => TITLE,
        };
        let (x, h) = (0.0, TITLE);
        (!self.shown().0.is_empty()).then_some(Rect { x, y, w, h })
    }

    #[cfg(test)]
    pub fn first(&self) -> Option<&str> {
        self.shown().0.first().map(|note| &note.says.title[..])
    }

    /// In a pane whose title and text have this size together, or in the window when there is no `id`. `who`: the name
    /// of that. `line`: the place of the line with the cursor, or of its cell.
    pub fn view(
        &mut self,
        id: Option<On<PaneId>>,
        who: &str,
        (width, height): (f32, f32),
        line: Option<Rect>,
        theme: &Theme,
    ) -> Option<El> {
        let (mut notes, mut more) = self.shown();
        if notes.is_empty() {
            return None;
        }
        let widest = WIDE.min(width - 2.0 * EDGE).floor();
        // With half of the text at most, one end is always free for the line with the cursor. One that somebody opened
        // to read it gets more.
        let share = if self.open.is_some() { 0.75 } else { 0.5 };
        let most = (height - TITLE) * share - EDGE;
        let (mut cards, wide, tall) = loop {
            let inside = widest - 2.0 * LINE;
            // Several have one width and one left line, or the code shows in pieces between them.
            let is_only = notes.len() == 1 && more == 0;
            let cards = notes.iter().map(|note| match self.card(note) {
                Card::Small => small(id, note, inside, is_only, theme),
                Card::Folded => full(id, who, note, self.sent(note.number), None, inside, theme),
                Card::Open => {
                    let sent = self.sent(note.number);
                    full(id, who, note, sent, Some(most), inside, theme)
                }
            });
            let rest = (more > 0).then(|| rest(more, inside, theme));
            let cards = rest.into_iter().chain(cards);
            let cards =
                cards.map(|(card, wide, tall)| (card, wide + 2.0 * LINE, tall + 2.0 * LINE));
            let cards: Vec<_> = cards.collect();
            let wide = cards.iter().map(|(_, wide, _)| *wide).fold(0.0, f32::max);
            let tall = cards.iter().map(|(_, _, tall)| tall + BETWEEN_CARDS);
            let tall = tall.sum::<f32>() - BETWEEN_CARDS;
            if notes.len() == 1 || tall <= most {
                break (cards, wide, tall);
            }
            self.leave_out(&mut notes);
            more += 1;
        };
        let top = TITLE + EDGE;
        let bottom = (height - EDGE - tall).max(top);
        let x = (width - EDGE - wide).round();
        let covers = |y: f32| {
            line.is_some_and(|line| y < line.y + line.h && line.y < y + tall && x < line.x + line.w)
        };
        self.end = match self.end {
            // It stays where somebody reads it.
            end if self.open.is_some() => end,
            End::Bottom if covers(bottom) && !covers(top) => End::Top,
            End::Top if covers(top) && !covers(bottom) => End::Bottom,
            end => end,
        };
        // The newest is the nearest to the corner.
        let y = match self.end {
            End::Bottom => bottom,
            End::Top => {
                cards.reverse();
                top
            }
        };
        let cards = cards.into_iter().map(|(card, wide, tall)| {
            let card = el()
                .size(wide, tall)
                .padding(LINE)
                .child(card.w_full().h_full());
            floating(card, AROUND, theme).focusable(false)
        });
        let all = col()
            .key("notes")
            .absolute(x, y.round())
            .size(wide, tall)
            .gap(BETWEEN_CARDS)
            .items_end()
            .on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| {
                s.hover_notes(id, is_there, tx);
            });
        Some(all.children(cards))
    }
}

/// The one that the gutter has too, in the same colour.
pub fn sign(level: Level, theme: &Theme) -> Option<El> {
    let (mark, group) = match level {
        Level::Error => (Mark::Error, "DiagnosticError"),
        Level::Warning => (Mark::Warning, "DiagnosticWarn"),
        Level::Info => (Mark::Information, "DiagnosticInfo"),
        Level::Progress => return None,
    };
    let color = Look::of_group(group, theme).color.unwrap_or(theme.ink);
    Some(gutter::sign(mark, color))
}

/// A card, and its width and height inside of its lines.
type Drawn = (El, f32, f32);

/// Words that wrap, and their height.
fn words(says: &str, font: TextStyle, color: Rgb, room: f32, lines: usize) -> (El, f32) {
    let room = room.max(1.0).floor();
    let wraps = RichLayoutOptions::new().wrap_anywhere();
    let (_, tall) = measure_with(says, &[], font, Some(room), wraps);
    let words = text(says.to_owned()).font(font).color(rgb(color)).w(room);
    let words = words.wrap_anywhere().max_lines(lines);
    (words, tall.min(lines as f32 * font.line_height))
}

fn quiet(says: String, theme: &Theme) -> El {
    text(says).font(theme.font).color(rgb(theme.quiet)).nowrap()
}

/// How often it came.
fn times(note: &Note) -> Option<String> {
    (note.times > 1).then(|| format!("{}\u{d7}", note.times))
}

/// A few words, such as "3 lines yanked". A click takes them away. `is_only`: no other card is there, and it is as wide
/// as its words.
fn small(id: Option<On<PaneId>>, note: &Note, widest: f32, is_only: bool, theme: &Theme) -> Drawn {
    let font = theme.font;
    let sign = (note.level > Level::Info)
        .then(|| sign(note.level, theme))
        .flatten();
    let has_place = sign.is_some() || !is_only;
    let times = times(note);
    let beside = times
        .as_ref()
        .map_or(0.0, |says| GAP + advance(says, font).ceil())
        + if has_place { SIGN + GAP } else { 0.0 }
        + 2.0 * SIDE;
    // One point more, since a text that just fits can lose its end.
    let natural = advance(&note.says.title, font).ceil() + 1.0;
    let wide = match is_only {
        true => (natural + beside).min(widest),
        false => widest,
    };
    let (says, tall) = words(&note.says.title, font, theme.ink, wide - beside, MOST_LINES);
    let around = LINE_HEIGHT - font.line_height;
    let number = note.number;
    let card = row()
        .key(format!("note-{number}"))
        .role("status")
        .label(note.says.title.clone())
        .px(SIDE)
        .pt(around / 2.0)
        .gap(GAP)
        .items_start()
        .on_press(move |s: &mut Window, _: &mut Tx| s.close_note(id, number))
        .children(has_place.then(|| el().size(SIGN, font.line_height).center().children(sign)))
        .child(says)
        .children(times.map(|says| quiet(says, theme)));
    (card, wide, tall + around)
}

/// The way to those that have no card.
fn rest(more: usize, wide: f32, theme: &Theme) -> Drawn {
    let says = format!("{more} more");
    let card = row()
        .key("notes-more")
        .role("button")
        .label("Open the list of the notifications")
        .cursor(Cursor::Pointer)
        .pl(SIDE + SIGN + GAP)
        .items_center()
        .hover_fill(rgb(theme.selected))
        .on_press(|s: &mut Window, tx: &mut Tx| {
            s.does(Did::Chose(Choice::Act(Action::Notices)), tx);
        });
    (card.child(quiet(says, theme)), wide, LINE_HEIGHT)
}

/// One with a head, a body, and the buttons below. `open`: with its details, and at most as high as this.
fn full(
    id: Option<On<PaneId>>,
    who: &str,
    note: &Note,
    sent: Option<&Sent>,
    open: Option<f32>,
    wide: f32,
    theme: &Theme,
) -> Drawn {
    let (number, says) = (note.number, &note.says);
    let who = sent.map_or(who, |sent| &sent.who);
    let selects = |words: El| words.selectable(open.is_some());
    let lines = if open.is_some() {
        usize::MAX
    } else {
        MOST_LINES
    };
    // ---- The head ----
    // All rows of a card are 20 high, with the font of 13.
    let row_height = (theme.font.size * 1.54).round();
    let title = theme.medium.lh(row_height);
    let height = row_height;
    let from = match times(note) {
        Some(times) => format!("{times}  {who}"),
        None => who.to_owned(),
    };
    let from_wide = (advance(&from, theme.font).ceil() + 1.0).min(WHO);
    let inside = wide - 2.0 * SIDE;
    let room = inside - (SIGN + GAP) - (GAP + from_wide) - (GAP + SIGN);
    let (head, head_tall) = words(&says.title, title, theme.ink, room, lines);
    let in_line = |wide: f32| row().size(wide, height).items_center();
    let label = match open {
        Some(_) => "Fold this notification",
        None => "Close this notification",
    };
    let closes = cross(label.to_owned(), true, theme)
        .role("button")
        .size(SIGN + 8.0, height)
        // Its sign ends where the words end.
        .mr(-4.0)
        .ml(-4.0)
        .on_press(move |s: &mut Window, _: &mut Tx| match open {
            Some(_) => s.fold_note(id),
            None => s.close_note(id, number),
        });
    let head = row()
        .gap(GAP)
        .items_start()
        .child(in_line(SIGN).children(sign(note.level, theme)))
        .child(selects(head))
        .child(in_line(from_wide).child(quiet(from, theme).truncate()))
        .child(closes);
    // ---- The body ----
    let mut top = col().px(SIDE).pt(ABOVE).child(head);
    let mut tall = ABOVE + head_tall + ABOVE;
    if !says.text.is_empty() {
        let font = theme.font.lh(row_height);
        let room = inside - (SIGN + GAP);
        let (body, body_tall) = words(&says.text, font, theme.quiet, room, lines);
        top = top.child(selects(body).ml(SIGN + GAP).mt(UNDER_TITLE));
        tall += UNDER_TITLE + body_tall;
    }
    let mut card = col()
        .key(format!("note-{number}"))
        .role("status")
        .label(says.whole())
        .selection_group(true)
        .child(top.h(tall));
    let divides = || el().w_full().h(LINE).fill(rgb(theme.line));
    // ---- The buttons ----
    let mut buttons = Vec::new();
    if let Some(offer) = note.offer {
        let does = button(offer.says(), theme.active, theme).key(format!("offer-{number}"));
        buttons
            .push(does.on_press(move |s: &mut Window, tx: &mut Tx| s.take_offer(id, number, tx)));
    }
    for (nth, action) in (1..).zip(sent.iter().flat_map(|sent| &sent.one.actions)) {
        let id = sent.map(|sent| sent.id);
        let does = button(&action.label, theme.active, theme).key(format!("action-{nth}"));
        buttons.push(does.on_press(move |s: &mut Window, tx: &mut Tx| {
            let does = id.map(|id| Did::Chose(Choice::Notice(id, Some(nth))));
            does.into_iter().for_each(|did| s.does(did, tx));
        }));
    }
    if !says.details.is_empty() {
        let says = if open.is_some() {
            "Hide details"
        } else {
            "Details"
        };
        let does = button(says, theme.ink, theme).key("details");
        buttons.push(does.on_press(move |s: &mut Window, _: &mut Tx| match open {
            Some(_) => s.fold_note(id),
            None => s.open_note(id, number),
        }));
    }
    let foot = if buttons.is_empty() { 0.0 } else { LINE + FOOT };
    // ---- The details ----
    if let Some(most) = open
        && !says.details.is_empty()
    {
        // A tab has no width here. One before a long path would only leave an empty row.
        let raw = says.details.replace("\n\t", "\n").replace('\t', "    ");
        let font = theme.mono.lh(row_height.max(theme.mono.size * 1.4).round());
        let room = inside - (SIGN + GAP);
        let (raw, raw_tall) = words(&raw, font, theme.ink, room, usize::MAX);
        let natural = raw_tall + 2.0 * GAP;
        let room = natural.min(most - tall - LINE - foot);
        let room = room.max(3.0 * font.line_height).floor();
        let key = format!("details-{number}");
        let raw = col().key(key.clone()).w_full().h(room).child(
            col()
                .pl(SIDE + SIGN + GAP)
                .py(GAP)
                .child(raw.selectable(true)),
        );
        let raw = match room < natural {
            true => raw
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(LINE_HEIGHT),
            false => raw,
        };
        card = card.child(divides()).child(raw);
        // It does not go to the text below the card.
        card = card.on_wheel(move |_: &mut Window, _: WheelEvent, tx: &mut Tx| {
            tx.forward_wheel_to(key.clone());
            false
        });
        tall += LINE + room;
    }
    if !buttons.is_empty() {
        // The words of the first button begin below those of the title.
        let row = row().w_full().h(FOOT).pl(SIDE + SIGN + GAP - BUTTON);
        card = card.child(divides()).child(row.children(buttons));
        tall += foot;
    }
    let card = match open {
        // A press on it is not one on the text below, and begins to select.
        Some(_) => card.on_press(|_: &mut Window, _: &mut Tx| {}),
        None => card
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut Window, _: &mut Tx| s.open_note(id, number)),
    };
    (card, wide, tall)
}

fn button(says: &str, color: Rgb, theme: &Theme) -> El {
    let words = text(says.to_owned())
        .font(theme.medium)
        .color(rgb(color))
        .nowrap();
    let button = row()
        .role("button")
        .label(says.to_owned())
        .cursor(Cursor::Pointer);
    let button = button.h_full().px(BUTTON).items_center();
    button.hover_fill(rgb(theme.selected)).child(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_nvim::talk::{Choice, Offer};

    use crate::shortcuts::{Keys, start};

    fn question(number: u64, is_replace: bool, keys: &[&str]) -> Question {
        let choices = keys.iter().map(|key| Choice {
            label: format!("Choice {key}"),
            key: (*key).to_owned(),
        });
        Question {
            number,
            says: "Which one?".to_owned(),
            answer: Answer::Choice {
                choices: choices.collect(),
                first: 1,
                is_replace,
                none: "escape",
            },
        }
    }

    fn key(name: &str) -> Did {
        Did::Key(name.parse().unwrap())
    }

    fn hears(asked: &mut Asked, did: &Did, now: f64) -> Heard {
        let does = match did {
            Did::Key(key) => start().in_list(key),
            _ => None,
        };
        asked.hears(did, does, now)
    }

    fn typed(text: &str) -> Did {
        Did::Text(text.to_owned())
    }

    #[test]
    fn what_somebody_typed_before_they_read_a_question_is_no_answer() {
        let open = |now| Asked::next(None, Some(question(1, false, &["y", "n"])), None, now);
        let mut asked = open(10.0).unwrap();
        for early in [typed("y"), key("y"), key("enter")] {
            assert_eq!(hears(&mut asked, &early, 10.39), Heard::Nothing);
        }
        assert_eq!(asked.picks(0, 10.39), Heard::Nothing);
        // The arrows do nothing that one cannot take back, and leaving is always safe.
        assert_eq!(hears(&mut asked, &key("up"), 10.1), Heard::Nothing);
        assert_eq!(
            hears(&mut asked, &key("enter"), 10.41),
            Heard::Answers(Some(0))
        );
        // The next Enter is not for what comes after it.
        assert_eq!(hears(&mut asked, &key("enter"), 10.5), Heard::Nothing);
        let mut asked = open(10.0).unwrap();
        assert_eq!(
            hears(&mut asked, &key("escape"), 10.1),
            Heard::Answers(None)
        );
        let mut asked = open(10.0).unwrap();
        assert_eq!(
            hears(&mut asked, &typed("N"), 11.0),
            Heard::Answers(Some(1))
        );
    }

    #[test]
    fn each_question_must_be_read_but_the_matches_of_one_replace_go_fast() {
        let after = |is_replace| {
            let first = Asked::next(None, Some(question(1, is_replace, &["y"])), None, 0.0);
            let mut first = first.unwrap();
            assert_eq!(hears(&mut first, &typed("y"), 1.0), Heard::Answers(Some(0)));
            // For a moment there is none.
            let between = Asked::next(Some(first), None, None, 1.01);
            assert_eq!(between.is_some(), is_replace);
            let next = Asked::next(between, Some(question(2, is_replace, &["y"])), None, 1.02);
            hears(&mut next.unwrap(), &typed("y"), 1.05)
        };
        assert_eq!(after(true), Heard::Answers(Some(0)));
        assert_eq!(after(false), Heard::Nothing);
    }

    #[test]
    fn the_file_says_which_keys_a_question_hears_and_a_letter_of_an_answer_wins() {
        let file = "leader_anywhere = 'ctrl+b'\n[list_keys]\n'j' = 'next'\n'y' = 'close'\n'x' = 'close'\n'ctrl+t' = 'take'";
        let keys = Keys::read(file).unwrap();
        let hears = |asked: &mut Asked, name: &str, now| {
            let key = name.parse().unwrap();
            let does = keys.in_list(&key);
            asked.hears(&Did::Key(key), does, now)
        };
        let open =
            || Asked::next(None, Some(question(1, false, &["y", "n", "a"])), None, 0.0).unwrap();
        let mut asked = open();
        // A letter can be meant for something else, until one read the question.
        assert_eq!(hears(&mut asked, "x", 0.1), Heard::Nothing);
        assert_eq!(hears(&mut asked, "ctrl+n", 1.0), Heard::Nothing);
        assert_eq!(asked.at, 1);
        hears(&mut asked, "j", 1.0);
        assert_eq!(asked.at, 2);
        assert_eq!(hears(&mut asked, "ctrl+t", 1.0), Heard::Answers(Some(2)));
        assert_eq!(hears(&mut open(), "y", 1.0), Heard::Answers(Some(0)));
        assert_eq!(hears(&mut open(), "x", 1.0), Heard::Answers(None));
    }

    #[test]
    fn a_number_that_begins_a_longer_one_waits_for_enter() {
        let keys = ["1", "2", "12"];
        let mut asked = Asked::next(None, Some(question(1, false, &keys)), None, 0.0).unwrap();
        assert_eq!(hears(&mut asked, &typed("1"), 1.0), Heard::Nothing);
        assert_eq!(
            hears(&mut asked, &key("enter"), 1.1),
            Heard::Answers(Some(0))
        );
        let mut asked = Asked::next(None, Some(question(2, false, &keys)), None, 0.0).unwrap();
        assert_eq!(hears(&mut asked, &typed("2"), 1.0), Heard::Answers(Some(1)));
    }

    #[test]
    fn the_field_of_a_question_gets_its_keys_when_somebody_read_it() {
        let question = Question {
            number: 1,
            says: "Name".to_owned(),
            answer: Answer::Text {
                text: String::new(),
                at: 0,
                is_secret: true,
            },
        };
        let mut asked = Asked::next(None, Some(question), None, 0.0).unwrap();
        assert_eq!(hears(&mut asked, &key("enter"), 0.2), Heard::Nothing);
        assert_eq!(hears(&mut asked, &key("escape"), 0.2), Heard::Passes);
        assert_eq!(hears(&mut asked, &typed("a"), 0.5), Heard::Passes);
    }

    fn note(number: u64, level: Level) -> Note {
        Note {
            number,
            level,
            says: Says::of(&format!("Note {number}")),
            times: 1,
            offer: None,
        }
    }

    #[test]
    fn a_note_goes_by_itself_and_not_while_nobody_can_see_it_or_while_the_mouse_is_there() {
        let mut said = Said::default();
        said.take(Notes(vec![note(1, Level::Info)]), 0.0);
        assert_eq!(said.look(false, 3.9), (false, Some(4.0)));
        // A question covers it.
        assert_eq!(said.look(true, 3.95), (false, None));
        assert!(!said.look(false, 5.9).0);
        said.hover(true, 5.9);
        assert_eq!(said.look(false, 60.0), (false, None));
        said.hover(false, 60.0);
        assert_eq!(said.look(false, 62.0), (true, None));
        // The old one does not come back with a new one.
        said.take(
            Notes(vec![note(1, Level::Info), note(2, Level::Error)]),
            70.0,
        );
        let (notes, missed) = said.shown();
        assert_eq!((notes.len(), notes[0].number, missed), (1, 2, 0));
        // More came than the server keeps.
        said.take(Notes((5..8).map(|n| note(n, Level::Info)).collect()), 71.0);
        assert_eq!(said.shown().1, 3);
        // The list of messages opened, and what comes next is not "and 8 more".
        said.take(Notes(vec![note(0, Level::Progress)]), 72.0);
        said.take(Notes(vec![note(9, Level::Info)]), 72.5);
        assert_eq!(said.shown().1, 0);
    }

    #[test]
    fn an_offer_stays_until_somebody_closes_it_or_it_has_no_sense() {
        let offer = |number| Note {
            offer: Some(Offer::Restart),
            ..note(number, Level::Info)
        };
        let mut said = Said::default();
        said.take(Notes(vec![offer(1), note(2, Level::Info)]), 0.0);
        assert_eq!(said.shown().0.len(), 2);
        // The other one goes alone.
        assert!(said.look(false, 4.0).0);
        assert_eq!(said.first(), Some("Note 1"));
        said.dismiss(1);
        assert_eq!(said.first(), None);
        // A new one, and then the server takes it back.
        said.take(Notes(vec![offer(3)]), 10.0);
        assert_eq!(said.first(), Some("Note 3"));
        said.take(Notes::default(), 11.0);
        assert_eq!(said.first(), None);
    }

    #[test]
    fn an_open_card_stays_until_it_is_folded_and_an_old_one_comes_from_the_list() {
        let mut said = Said::default();
        let first = note(1, Level::Info);
        said.take(Notes(vec![first.clone()]), 0.0);
        said.open(first.clone());
        assert_eq!(said.look(false, 60.0), (false, None));
        // Neither what one types nor newer ones take it away, and the oldest of the others goes.
        said.typed();
        said.take(Notes((1..6).map(|n| note(n, Level::Info)).collect()), 61.0);
        let (notes, more) = said.shown();
        let numbers: Vec<_> = notes.iter().map(|note| note.number).collect();
        assert_eq!((numbers, more), (vec![1, 4, 5], 2));
        // It has its time again when it is folded.
        assert!(said.fold());
        assert!(!said.look(false, 61.5).0);
        assert!(said.look(false, 65.0).0);
        assert_eq!(said.first(), None);
        said.open(first);
        assert_eq!(said.first(), Some("Note 1"));
        assert!(said.fold());
        assert_eq!(said.first(), None);
    }

    #[test]
    fn what_kea_says_itself_goes_with_the_next_key_and_the_notes_stay() {
        let mut said = Said::default();
        said.tell("Dropped", 0.0);
        // The next picture has no notes, and that is not the list of messages.
        said.take(Notes::default(), 0.1);
        assert_eq!(said.first(), Some("Dropped"));
        said.take(Notes(vec![note(1, Level::Info)]), 0.2);
        assert_eq!(said.shown().0.len(), 2);
        assert!(said.typed());
        assert_eq!(said.first(), Some("Note 1"));
        // Before the first note, nobody knows its number, and none was missed.
        let mut other = Said::default();
        other.take(Notes(vec![note(0, Level::Progress)]), 0.0);
        other.tell("Dropped", 0.1);
        other.take(Notes(vec![note(900, Level::Info)]), 0.2);
        assert_eq!((other.shown().0.len(), other.shown().1), (2, 0));
        // The same one again opens the box again.
        assert!(said.look(false, 10.1).0);
        said.tell("Dropped", 11.0);
        assert_eq!((said.first(), said.shown().1), (Some("Dropped"), 0));
    }

    #[test]
    fn the_progress_of_a_server_opens_no_card() {
        let mut said = Said::default();
        said.take(Notes(vec![note(0, Level::Progress)]), 0.0);
        assert_eq!(said.first(), None);
        assert_eq!(said.look(false, 0.0), (false, None));
        assert_eq!(said.progress(), Some("Note 0"));
    }
}
