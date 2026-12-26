//! What Neovim says and asks, as Kea draws it: notes in a box in the bottom right corner of the pane, and one form for every
//! question. The form has the lines of the panel (`panel.rs`), so that all of them look the same. The window has such a box
//! too, for what no pane can say.

use kea_nvim::talk::{Answer, Level, Note, Notes, Offer, Question};
use rune::text::measure;
use rune::{Cursor, El, Tx, col, el, row, text};

use super::card::EDGE;
use super::gutter;
use super::look::{Look, Mark};
use crate::draw::{AROUND, floating, rgb};
use crate::layout::{LINE, Rect, TITLE};
use crate::machine::On;
use crate::order::Did;
use crate::panel::{LINE_HEIGHT, PAD, step};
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

/// How long the box stays after its last note, in seconds.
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

/// The notes of a pane are rows of one box, so that nothing moves when one of them gets old. `Closed` becomes `Open` with
/// a new note, `Open` becomes `Held` under the mouse, and its time closes it.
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

/// Where at the right of the pane the box stands. It goes to the other end only when it would cover the line with the cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum End {
    #[default]
    Bottom,
    Top,
}

#[derive(Default)]
pub struct Said {
    notes: Notes,
    /// What Kea itself says. It is the last row.
    own: Option<Note>,
    stay: Stay,
    end: End,
    /// The numbers of the offers that the person closed. All others stay, whatever [`Stay`] says.
    pub closed: Vec<u64>,
}

/// Of one note. A click shows all of it.
const MOST_LINES: usize = 3;
/// The place of a sign. With the room after it, the words begin under the name in the title.
const SIGN: f32 = 20.0;
const GAP: f32 = 8.0;
/// Above what stands below the words.
const ABOVE: f32 = 6.0;
/// The box is as wide as its words, up to this.
const WIDE: f32 = 420.0;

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

    /// `first`: the number of the first note that is new.
    fn opens(&mut self, first: u64, last: f64) {
        self.stay = match self.stay {
            Stay::Closed => {
                self.end = End::Bottom;
                Stay::Open { first, until: last }
            }
            Stay::Open { first, until } => Stay::Open {
                first,
                until: until.max(last),
            },
            held => held,
        };
    }

    /// What went wrong in Kea itself. It takes the place of the one before.
    pub fn tell(&mut self, text: String, now: f64) {
        let after = self.notes.0.last().map_or(1, |note| note.number + 1);
        self.own = Some(Note {
            number: 0,
            level: Level::Error,
            text,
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
        note.map(|note| &note.text[..])
    }

    /// Whether it closed, and when it does. `is_covered`: something else is open in the pane, and one does not see it.
    pub fn look(&mut self, is_covered: bool, now: f64) -> (bool, Option<f64>) {
        let Stay::Open { first, until } = self.stay else {
            return (false, None);
        };
        if is_covered {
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
        let shown = self.shown();
        shown.is_some_and(|(notes, _)| notes.iter().any(|note| note.number == number))
    }

    /// The offers stay.
    pub fn close(&mut self) {
        (self.stay, self.own) = (Stay::Closed, None);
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

    fn shown(&self) -> Option<(Vec<&Note>, u64)> {
        let first = match self.stay {
            Stay::Open { first, .. } | Stay::Held { first } => first,
            Stay::Closed => u64::MAX,
        };
        let new = self.notes.0.iter().filter(|note| note.number >= first);
        let last = new
            .clone()
            .next_back()
            .map_or(first, |note| note.number + 1);
        let missed = (last - first).saturating_sub(new.count() as u64);
        let notes = self.notes.0.iter().filter(|note| match note.offer {
            Some(_) => !self.closed.contains(&note.number),
            None => note.number >= first,
        });
        let all: Vec<_> = notes.chain(&self.own).collect();
        (!all.is_empty()).then_some((all, missed))
    }

    #[cfg(test)]
    pub fn first(&self) -> Option<&str> {
        self.shown().map(|(notes, _)| &notes[0].text[..])
    }

    /// In a pane whose title and text have this size together, or in the window when there is no `id`. `line`: the place
    /// of the line with the cursor, or of its cell.
    pub fn view(
        &mut self,
        id: Option<On<PaneId>>,
        (width, height): (f32, f32),
        line: Option<Rect>,
        theme: &Theme,
    ) -> Option<El> {
        let (mut notes, mut missed) = self.shown()?;
        let has_signs = notes.iter().any(|note| sign(note.level, theme).is_some());
        let around = 2.0 * (LINE + PAD) + if has_signs { SIGN + GAP } else { 0.0 };
        let widest = WIDE.min(width - 2.0 * EDGE).floor();
        // With half of the text at most, one end is always free for the line with the cursor.
        let most = (height - TITLE) / 2.0 - EDGE;
        let (rows, wide, tall) = loop {
            let last = notes.len() - 1;
            let besides = notes.iter().enumerate().map(|(at, note)| {
                let missed = if at == last { missed } else { 0 };
                beside(id, note, missed, theme)
            });
            let besides: Vec<_> = besides.collect();
            let natural = notes.iter().zip(&besides).map(|(note, (_, beside))| {
                // One point more, since a text that just fits can lose its end.
                let closes = if note.offer.is_some() {
                    GAP + SIGN
                } else {
                    0.0
                };
                measure(&note.text, &[], theme.font, None).0.ceil() + 1.0 + beside + closes
            });
            let wide = (natural.fold(0.0, f32::max) + around).min(widest);
            let rows = notes.iter().zip(besides).map(|(note, beside)| {
                let room = (wide - around, most - 2.0 * LINE);
                one(id, note, beside, has_signs, room, theme)
            });
            let (rows, heights): (Vec<_>, Vec<_>) = rows.unzip();
            let tall = 2.0 * LINE + heights.iter().sum::<f32>();
            if last == 0 || tall <= most {
                break (rows, wide, tall);
            }
            notes.remove(0);
            missed += 1;
        };
        let top = TITLE + EDGE;
        let bottom = (height - EDGE - tall).max(top);
        let x = (width - EDGE - wide).round();
        let covers = |y: f32| {
            line.is_some_and(|line| y < line.y + line.h && line.y < y + tall && x < line.x + line.w)
        };
        self.end = match self.end {
            End::Bottom if covers(bottom) && !covers(top) => End::Top,
            End::Top if covers(top) && !covers(bottom) => End::Bottom,
            end => end,
        };
        let y = match self.end {
            End::Bottom => bottom,
            End::Top => top,
        };
        let card = col()
            .key("notes")
            .absolute(x, y.round())
            .size(wide, tall)
            .pt(LINE)
            .px(LINE)
            .focusable(false)
            .on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| {
                s.hover_notes(id, is_there, tx);
            })
            .on_press(move |s: &mut Window, tx: &mut Tx| s.press_notes(id, tx));
        Some(floating(card.children(rows), AROUND, theme))
    }
}

/// The one that the gutter has too, in the same colour.
pub fn sign(level: Level, theme: &Theme) -> Option<El> {
    let (mark, group) = match level {
        Level::Error => (Mark::Error, "DiagnosticError"),
        Level::Warning => (Mark::Warning, "DiagnosticWarn"),
        Level::Info | Level::Progress => return None,
    };
    let color = Look::of_group(group, theme).color.unwrap_or(theme.ink);
    Some(gutter::sign(mark, color))
}

/// What stands at the right of a note, or below it: how often it came, how many more there are, and what one can do. And
/// how wide that is.
fn beside(id: Option<On<PaneId>>, note: &Note, missed: u64, theme: &Theme) -> (Vec<El>, f32) {
    let mut more = Vec::new();
    let mut beside = 0.0;
    let mut add = |says: &str, font, color| {
        beside += GAP + rune::text::advance(says, font).ceil();
        text(says.to_owned()).font(font).color(rgb(color)).nowrap()
    };
    if note.times > 1 {
        more.push(add(
            &format!("{}\u{d7}", note.times),
            theme.font,
            theme.quiet,
        ));
    }
    if missed > 0 {
        more.push(add(&format!("and {missed} more"), theme.font, theme.quiet));
    }
    if let (Some(offer), Some(id)) = (note.offer, id) {
        let key = match offer {
            Offer::Show(buffer) => format!("show-{buffer}"),
            Offer::Colours(buffer) => format!("colours-{buffer}"),
            Offer::Restart => "restart".to_owned(),
        };
        let action = add(offer.says(), theme.medium, theme.active)
            .key(key)
            .role("button")
            .cursor(Cursor::Pointer);
        more.push(action.on_press(move |s: &mut Window, tx: &mut Tx| s.take_offer(id, offer, tx)));
    }
    (more, beside)
}

/// A row of the box, and its height: the sign, the words, and what is beside them. `has_signs`: some row has one, and
/// the words of all begin at the same place. `room`: for the words and what is beside them.
fn one(
    id: Option<On<PaneId>>,
    note: &Note,
    (more, beside): (Vec<El>, f32),
    has_signs: bool,
    (room, most): (f32, f32),
    theme: &Theme,
) -> (El, f32) {
    let line_height = theme.font.line_height;
    // One that does not go by itself has a cross.
    let closes = id.filter(|_| note.offer.is_some()).map(|id| {
        let number = note.number;
        let cross = cross("Close this notification".to_owned(), true, theme);
        cross
            .role("button")
            .size(SIGN, line_height)
            .on_press(move |s: &mut Window, _: &mut Tx| s.close_note(id, number))
    });
    let room = room - closes.as_ref().map_or(0.0, |_| GAP + SIGN);
    // Words that need several lines get all of the width.
    let (natural, _) = measure(&note.text, &[], theme.font, None);
    let is_below = beside > 0.0 && natural + beside > room;
    let (room, below) = match is_below {
        true => (room, ABOVE + line_height),
        false => (room - beside, 0.0),
    };
    // One line is as high as a row of a list.
    let around = LINE_HEIGHT - line_height;
    let lines = ((most - around - below) / line_height) as usize;
    let lines = lines.clamp(1, MOST_LINES);
    let (_, words) = measure(&note.text, &[], theme.font, Some(room.max(1.0)));
    let words = words.min(lines as f32 * line_height);
    let says = text(note.text.clone()).font(theme.font);
    let says = says.color(rgb(theme.ink)).wrap().max_lines(lines).w_full();
    let more = row().gap(GAP).children(more);
    let says = col().grow(1.0).min_w(0.0).flex_basis(0.0).child(says);
    let (says, more) = match is_below {
        true => (says.child(more.pt(ABOVE)), None),
        false => (says, (beside > 0.0).then_some(more)),
    };
    let sign = has_signs.then(|| {
        // In the middle of the first line.
        let place = el().size(SIGN, line_height).center();
        place.children(sign(note.level, theme))
    });
    let height = (words + below + around).round();
    let row = row()
        .key(format!("note-{}", note.number))
        .role("status")
        .label(note.text.clone())
        .w_full()
        .h(height)
        .px(PAD)
        .pt(around / 2.0)
        .gap(GAP)
        .items_start()
        .children(sign)
        .child(says)
        .children(more)
        .children(closes);
    (row, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_nvim::talk::Choice;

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
            text: format!("Note {number}"),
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
        let (notes, missed) = said.shown().unwrap();
        assert_eq!((notes.len(), notes[0].number, missed), (1, 2, 0));
        // More came than the server keeps.
        said.take(Notes((5..8).map(|n| note(n, Level::Info)).collect()), 71.0);
        assert_eq!(said.shown().unwrap().1, 3);
        // The list of messages opened, and what comes next is not "and 8 more".
        said.take(Notes(vec![note(0, Level::Progress)]), 72.0);
        said.take(Notes(vec![note(9, Level::Info)]), 72.5);
        assert_eq!(said.shown().unwrap().1, 0);
    }

    #[test]
    fn an_offer_stays_until_somebody_closes_it_or_it_has_no_sense() {
        let offer = |number| Note {
            offer: Some(Offer::Restart),
            ..note(number, Level::Info)
        };
        let mut said = Said::default();
        said.take(Notes(vec![offer(1), note(2, Level::Info)]), 0.0);
        assert_eq!(said.shown().unwrap().0.len(), 2);
        // The other one goes alone.
        assert!(said.look(false, 4.0).0);
        assert_eq!(said.first(), Some("Note 1"));
        said.closed.push(1);
        assert!(said.shown().is_none());
        // A new one, and then the server takes it back.
        said.take(Notes(vec![offer(3)]), 10.0);
        assert_eq!(said.first(), Some("Note 3"));
        said.take(Notes::default(), 11.0);
        assert!(said.shown().is_none());
    }

    #[test]
    fn what_kea_says_itself_goes_with_the_next_key_and_the_notes_stay() {
        let mut said = Said::default();
        said.tell("Dropped".to_owned(), 0.0);
        // The next picture has no notes, and that is not the list of messages.
        said.take(Notes::default(), 0.1);
        assert_eq!(said.first(), Some("Dropped"));
        said.take(Notes(vec![note(1, Level::Info)]), 0.2);
        assert_eq!(said.shown().unwrap().0.len(), 2);
        assert!(said.typed());
        assert_eq!(said.first(), Some("Note 1"));
        // The same one again opens the box again.
        assert!(said.look(false, 10.1).0);
        said.tell("Dropped".to_owned(), 11.0);
        assert_eq!(
            (said.first(), said.shown().unwrap().1),
            (Some("Dropped"), 0)
        );
    }

    #[test]
    fn the_progress_of_a_server_opens_no_card() {
        let mut said = Said::default();
        said.take(Notes(vec![note(0, Level::Progress)]), 0.0);
        assert!(said.shown().is_none());
        assert_eq!(said.look(false, 0.0), (false, None));
        assert_eq!(said.progress(), Some("Note 0"));
    }
}
