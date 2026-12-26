//! What Neovim says and asks, as Kea draws it: notes in a corner of the pane, and one form for every question. The form
//! has the lines of the panel (`panel.rs`), so that all of them look the same.

use kea_nvim::talk::{Answer, Level, Note, Notes, Offer, Question};
use kea_term::Key;
use rune::text::measure;
use rune::{Cursor, El, Tx, col, el, row, text};

use crate::agent::DOT;
use crate::draw::rgb;
use crate::layout::{LINE, Rect, TITLE};
use crate::machine::On;
use crate::order::Did;
use crate::theme::{ROUND, Theme};
use crate::window::Window;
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

    pub fn hears(&mut self, did: &Did, now: f64) -> Heard {
        let is_key = |name: &str| matches!(did, Did::Key(key) if name.parse::<Key>().is_ok_and(|named| named == *key));
        let steps = [
            ("down", 1),
            ("tab", 1),
            ("ctrl+n", 1),
            ("up", -1),
            ("shift+tab", -1),
            ("ctrl+p", -1),
        ];
        let step = steps.iter().find(|(name, _)| is_key(name));
        let leaves = is_key("escape") || is_key("ctrl+c") || is_key("ctrl+[");
        match self.state {
            State::Answered { since } if now < since + LOST => return Heard::Nothing,
            State::Unread { since } if now < since + UNREAD => {
                // One can leave it at once, or look around.
                if !leaves && step.is_none() {
                    return Heard::Nothing;
                }
            }
            State::Unread { .. } | State::Read | State::Answered { .. } => self.state = State::Read,
        }
        let Answer::Choice { choices, .. } = &self.question.answer else {
            return Heard::Passes;
        };
        if let Some((_, by)) = step {
            let count = choices.len() as isize;
            self.at = (self.at as isize + by).rem_euclid(count.max(1)) as usize;
            return Heard::Nothing;
        }
        if leaves {
            return self.answers(None, now);
        }
        if is_key("enter") {
            return self.answers(Some(self.at), now);
        }
        let typed = match did {
            Did::Text(text) => text.to_lowercase(),
            Did::Key(key) => key.to_string().to_lowercase(),
            Did::Paste(_) | Did::Chose(_) => return Heard::Nothing,
        };
        let typed = match typed.strip_prefix("shift+").unwrap_or(&typed) {
            " " => "space",
            typed => typed,
        };
        let Some(at) = choices.iter().position(|one| one.key == typed) else {
            return Heard::Nothing;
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

/// How long a card stays after its last note, in seconds.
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

/// The notes of a pane are one card, so that nothing moves when one of them gets old. `Closed` becomes `Open` with a new
/// note, `Open` becomes `Held` under the mouse, and its time closes it.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Card {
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

/// The corner at the right where the card stands. It goes to the other one only when it would cover the line with the
/// cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Corner {
    #[default]
    Top,
    Bottom,
}

#[derive(Default)]
pub struct Said {
    notes: Notes,
    card: Card,
    corner: Corner,
    /// It does not get smaller while it is open.
    width: f32,
}

const WIDEST: f32 = 340.0;
const PAD: (f32, f32) = (12.0, 9.0);
/// From the edges of the pane.
const MARGIN: f32 = 10.0;
/// Between two notes.
const GAP: f32 = 7.0;
/// Of one note. A click shows all of it.
const MOST_LINES: usize = 3;
/// Beside the text of a note: the dot of an error, and how often it came.
const SIDE: f32 = 8.0;

impl Said {
    pub fn take(&mut self, notes: Notes, now: f64) {
        let is_new = |note: &&Note| note.level > Level::Progress && !self.notes.0.contains(note);
        let new: Vec<_> = notes.0.iter().filter(is_new).collect();
        if let Some(from) = new.first().map(|note| note.number) {
            let last = new.iter().map(|note| now + stays(note.level));
            let last = last.fold(0.0, f64::max);
            self.card = match self.card {
                Card::Closed => {
                    self.width = 0.0;
                    self.corner = Corner::Top;
                    Card::Open {
                        first: from,
                        until: last,
                    }
                }
                Card::Open { first, until } => Card::Open {
                    first,
                    until: until.max(last),
                },
                held => held,
            };
        }
        // The list of messages is open now, and has them all.
        if notes.0.iter().all(|note| note.level == Level::Progress) {
            self.card = Card::Closed;
        }
        self.notes = notes;
    }

    /// What a language server does now.
    pub fn progress(&self) -> Option<&str> {
        let mut notes = self.notes.0.iter();
        let note = notes.find(|note| note.level == Level::Progress);
        note.map(|note| &note.text[..])
    }

    /// Whether it closed, and when it does. `is_covered`: something else is open in the pane, and one does not see it.
    pub fn look(&mut self, is_covered: bool, now: f64) -> (bool, Option<f64>) {
        let Card::Open { first, until } = self.card else {
            return (false, None);
        };
        if is_covered {
            let until = until.max(now + AFTER);
            self.card = Card::Open { first, until };
            return (false, None);
        }
        if now >= until {
            self.card = Card::Closed;
            return (true, None);
        }
        (false, Some(until))
    }

    pub fn close(&mut self) {
        self.card = Card::Closed;
    }

    pub fn hover(&mut self, is_there: bool, now: f64) {
        self.card = match self.card {
            Card::Open { first, .. } if is_there => Card::Held { first },
            Card::Held { first } if !is_there => Card::Open {
                first,
                until: now + AFTER,
            },
            card => card,
        };
    }

    fn shown(&self) -> Option<(Vec<&Note>, u64)> {
        let (Card::Open { first, .. } | Card::Held { first }) = self.card else {
            return None;
        };
        let notes = self.notes.0.iter().filter(|note| note.number >= first);
        let notes: Vec<_> = notes.collect();
        let last = notes.last()?.number;
        let missed = (last + 1 - first).saturating_sub(notes.len() as u64);
        Some((notes, missed))
    }

    /// In the pane, which is here. `line`: the top and the bottom of the line with the cursor.
    pub fn view(
        &mut self,
        id: On<PaneId>,
        pane: Rect,
        line: Option<(f32, f32)>,
        theme: &Theme,
    ) -> Option<El> {
        let (notes, missed) = self.shown()?;
        let most = WIDEST.min(pane.w - 2.0 * MARGIN);
        let line_height = theme.font.line_height;
        let mut wide: f32 = 0.0;
        let mut height = 2.0 * (PAD.1 + LINE);
        let mut lines = Vec::new();
        for note in notes {
            let color = match note.level {
                Level::Error => Some(theme.failed),
                Level::Warning => Some(theme.ansi[3]),
                Level::Info | Level::Progress => None,
            };
            let dot = color.map(|color| {
                let dot = el().size(DOT, DOT).radius(DOT / 2.0).fill(rgb(color));
                // In the middle of the first line.
                row().h(line_height).items_center().child(dot)
            });
            let times = (note.times > 1).then(|| format!("{}\u{d7}", note.times));
            // Only a note with a color has one.
            let beside_dot = dot.as_ref().map_or(0.0, |_| DOT + SIDE);
            let beside = beside_dot
                + times.as_ref().map_or(0.0, |times| {
                    rune::text::advance(times, theme.font).ceil() + SIDE
                });
            let room = most - 2.0 * (PAD.0 + LINE) - beside;
            let (w, h) = measure(&note.text, &[], theme.font, Some(room));
            wide = wide.max(w.ceil() + 1.0 + beside);
            height += h.min(MOST_LINES as f32 * line_height) + GAP;
            let says = text(note.text.clone()).font(theme.font);
            let says = says.color(rgb(theme.ink)).wrap().max_lines(MOST_LINES);
            let times = times.map(|times| text(times).font(theme.font).color(rgb(theme.quiet)));
            let offer = note.offer;
            let note = row()
                .key(format!("note-{}", note.number))
                .role("status")
                .label(note.text.clone())
                .w_full()
                .gap(SIDE)
                .items_start()
                .children(dot)
                .child(says.grow(1.0).min_w(0.0).flex_basis(0.0))
                .children(times);
            lines.push(note);
            if let Some(offer) = offer {
                let (says, key) = match offer {
                    Offer::Show(buffer) => ("Show it", format!("show-{buffer}")),
                    Offer::Restart => ("Restart the editor", "restart".to_owned()),
                };
                let action = text(says).font(theme.medium).color(rgb(theme.active));
                let action = action
                    .key(key)
                    .role("button")
                    // Under the text, right of the dot.
                    .ml(beside_dot)
                    .cursor(Cursor::Pointer);
                let shows = move |s: &mut Window, tx: &mut Tx| s.take_offer(id, offer, tx);
                lines.push(action.on_press(shows));
                height += theme.medium.line_height + GAP;
            }
        }
        if missed > 0 {
            let says = format!("and {missed} more");
            wide = wide.max(rune::text::advance(&says, theme.font).ceil());
            height += line_height + GAP;
            lines.push(text(says).font(theme.font).color(rgb(theme.quiet)));
        }
        height -= GAP;
        self.width = self
            .width
            .max(wide + 2.0 * (PAD.0 + LINE))
            .min(most)
            .round();
        let height = height.round();
        let top = pane.y + TITLE + MARGIN;
        let bottom = (pane.y + pane.h - MARGIN - height).max(top);
        let covers = |y: f32| line.is_some_and(|(from, to)| y < to && from < y + height);
        self.corner = match self.corner {
            Corner::Top if covers(top) && !covers(bottom) => Corner::Bottom,
            Corner::Bottom if covers(bottom) && !covers(top) => Corner::Top,
            corner => corner,
        };
        let y = match self.corner {
            Corner::Top => top,
            Corner::Bottom => bottom,
        };
        let card = col()
            .key(format!("notes-{}-{}", id.machine.0, id.id.0))
            .absolute((pane.x + pane.w - MARGIN - self.width).round(), y.round())
            .size(self.width, height)
            .px(PAD.0 + LINE)
            .py(PAD.1 + LINE)
            .gap(GAP)
            .radius(ROUND)
            .clip_x()
            .clip_y()
            .fill(rgb(theme.surface))
            .border(LINE, rgb(theme.line))
            .focusable(false)
            .on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| {
                s.hover_notes(id, is_there, tx);
            })
            .on_press(move |s: &mut Window, tx: &mut Tx| s.show_messages(id, tx));
        Some(card.children(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_nvim::talk::Choice;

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

    fn typed(text: &str) -> Did {
        Did::Text(text.to_owned())
    }

    #[test]
    fn what_somebody_typed_before_they_read_a_question_is_no_answer() {
        let open = |now| Asked::next(None, Some(question(1, false, &["y", "n"])), None, now);
        let mut asked = open(10.0).unwrap();
        for early in [typed("y"), key("y"), key("enter")] {
            assert_eq!(asked.hears(&early, 10.39), Heard::Nothing);
        }
        assert_eq!(asked.picks(0, 10.39), Heard::Nothing);
        // The arrows do nothing that one cannot take back, and leaving is always safe.
        assert_eq!(asked.hears(&key("up"), 10.1), Heard::Nothing);
        assert_eq!(asked.hears(&key("enter"), 10.41), Heard::Answers(Some(0)));
        // The next Enter is not for what comes after it.
        assert_eq!(asked.hears(&key("enter"), 10.5), Heard::Nothing);
        let mut asked = open(10.0).unwrap();
        assert_eq!(asked.hears(&key("escape"), 10.1), Heard::Answers(None));
        let mut asked = open(10.0).unwrap();
        assert_eq!(asked.hears(&typed("N"), 11.0), Heard::Answers(Some(1)));
    }

    #[test]
    fn each_question_must_be_read_but_the_matches_of_one_replace_go_fast() {
        let after = |is_replace| {
            let first = Asked::next(None, Some(question(1, is_replace, &["y"])), None, 0.0);
            let mut first = first.unwrap();
            assert_eq!(first.hears(&typed("y"), 1.0), Heard::Answers(Some(0)));
            // For a moment there is none.
            let between = Asked::next(Some(first), None, None, 1.01);
            assert_eq!(between.is_some(), is_replace);
            let next = Asked::next(between, Some(question(2, is_replace, &["y"])), None, 1.02);
            next.unwrap().hears(&typed("y"), 1.05)
        };
        assert_eq!(after(true), Heard::Answers(Some(0)));
        assert_eq!(after(false), Heard::Nothing);
    }

    #[test]
    fn a_number_that_begins_a_longer_one_waits_for_enter() {
        let keys = ["1", "2", "12"];
        let mut asked = Asked::next(None, Some(question(1, false, &keys)), None, 0.0).unwrap();
        assert_eq!(asked.hears(&typed("1"), 1.0), Heard::Nothing);
        assert_eq!(asked.hears(&key("enter"), 1.1), Heard::Answers(Some(0)));
        let mut asked = Asked::next(None, Some(question(2, false, &keys)), None, 0.0).unwrap();
        assert_eq!(asked.hears(&typed("2"), 1.0), Heard::Answers(Some(1)));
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
        assert_eq!(asked.hears(&key("enter"), 0.2), Heard::Nothing);
        assert_eq!(asked.hears(&key("escape"), 0.2), Heard::Passes);
        assert_eq!(asked.hears(&typed("a"), 0.5), Heard::Passes);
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
    fn the_progress_of_a_server_opens_no_card() {
        let mut said = Said::default();
        said.take(Notes(vec![note(0, Level::Progress)]), 0.0);
        assert!(said.shown().is_none());
        assert_eq!(said.look(false, 0.0), (false, None));
        assert_eq!(said.progress(), Some("Note 0"));
    }
}
