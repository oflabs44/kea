//! What language servers say about a word, and what is wrong there, as data. `editor.lua` sends it (`kea_card`), the
//! server passes it on as it is, and a client reads a [`Card`] from it.

use std::ops::Range;

use kea_protocol::client::Highlight;
use rmpv::Value;

/// The event: the parts of a [`Card`], or nothing when none is open.
pub const CARD: &str = "kea_card";

pub const GIVE: &str = "Give this to an agent";

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// Each card has another one. The same one again has more parts, below those of before.
    pub number: u64,
    /// Somebody pressed its key again, and scrolls in it.
    pub is_entered: bool,
    /// The word in the grid of the pane: its first and last row, and its first and last column in the first one.
    pub rows: (usize, usize),
    pub cols: (usize, usize),
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// A diagnostic.
    Found {
        severity: Severity,
        text: String,
        /// Who says it, and its code there: `rustc E0308`.
        from: String,
    },
    /// What one can do about it. `first`: the number of the first one for [`crate::input::Input::Fix`].
    Fixes {
        first: usize,
        titles: Vec<String>,
    },
    /// The person can give what is wrong to an agent (`editor.give`).
    Give,
    Said(Said),
    /// The function that one calls, while one types what it gets.
    Call {
        form: String,
        /// What is known about each argument, and it can be nothing.
        about: Vec<Said>,
        /// The one that the cursor is at, and its bytes in the form.
        argument: Option<(usize, Range<usize>)>,
        /// The form is this one, from 1, of so many.
        nth: usize,
        of: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

/// The text of a language server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Said {
    pub text: String,
    /// It is not Markdown.
    pub is_plain: bool,
    /// Kea left out the rest.
    pub is_long: bool,
    pub highlights: Vec<Highlight>,
    /// The bytes of the text that have a highlight. A later one covers those before it.
    pub marks: Vec<(Range<usize>, usize)>,
}

pub(crate) fn index(value: Option<&Value>) -> Option<usize> {
    usize::try_from(value?.as_u64()?).ok()
}

pub(crate) fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(calm(&String::from_utf8_lossy(text.as_bytes()))),
        _ => None,
    }
}

/// Without what a text can do to the letters around it, such as to turn their order. Each byte stays at its place, for
/// the marks.
fn calm(text: &str) -> String {
    let turns = |c| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut calm = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => calm.push(c),
            c if c.is_control() => calm.extend(std::iter::repeat_n(' ', c.len_utf8())),
            // As many bytes, and nothing that one sees.
            c if turns(c) => calm.push('\u{200b}'),
            c => calm.push(c),
        }
    }
    calm
}

pub(crate) fn list(value: Option<&Value>) -> &[Value] {
    // An empty table of Lua can be a map.
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// As `colours_of_code` in `editor.lua` gives them.
pub(crate) fn highlights(value: Option<&Value>) -> Vec<Highlight> {
    let highlights = list(value).iter().map(|one| {
        let one = list(Some(one));
        let flag = |at: usize| one.get(at).and_then(Value::as_bool) == Some(true);
        Highlight {
            name: text(one.first()).unwrap_or_default(),
            bold: flag(1),
            italic: flag(2),
            underline: flag(3),
        }
    });
    highlights.collect()
}

pub(crate) fn marks(value: Option<&Value>) -> Vec<(Range<usize>, usize)> {
    let marks = list(value).iter().filter_map(|mark| {
        let [from, to, highlight] = [0, 1, 2].map(|at| index(list(Some(mark)).get(at)));
        Some((from?..to?, highlight?))
    });
    marks.collect()
}

impl Card {
    pub(crate) fn read(args: &[Value]) -> Option<Card> {
        let place = list(args.get(2));
        Some(Card {
            number: args.first()?.as_u64()?,
            is_entered: args.get(1)?.as_bool()?,
            rows: (index(place.first())?, index(place.get(3))?),
            cols: (index(place.get(1))?, index(place.get(2))?),
            parts: list(args.get(3)).iter().filter_map(Part::read).collect(),
        })
    }
}

impl Part {
    pub(crate) fn read(part: &Value) -> Option<Part> {
        let [kind, args @ ..] = part.as_array()?.as_slice() else {
            return None;
        };
        let flag = |at: usize| args.get(at).and_then(Value::as_bool) == Some(true);
        Some(match kind.as_str()? {
            "found" => Part::Found {
                severity: match args.first()?.as_u64()? {
                    1 => Severity::Error,
                    2 => Severity::Warning,
                    3 => Severity::Information,
                    _ => Severity::Hint,
                },
                text: text(args.get(1))?,
                from: text(args.get(2))?,
            },
            "fixes" => Part::Fixes {
                first: index(args.first())?,
                titles: (list(args.get(1)).iter())
                    .filter_map(|title| text(Some(title)))
                    .collect(),
            },
            "give" => Part::Give,
            "call" => {
                let said = |part: &Value| match Part::read(part) {
                    Some(Part::Said(said)) => said,
                    _ => Said::default(),
                };
                let form = text(args.first())?;
                let argument = list(args.get(2));
                let [at, from, to] = [0, 1, 2].map(|part| index(argument.get(part)));
                let argument = at.zip(from.zip(to).map(|(from, to)| from..to));
                Part::Call {
                    argument: argument.filter(|(_, at)| form.get(at.clone()).is_some()),
                    form,
                    about: list(args.get(1)).iter().map(said).collect(),
                    nth: index(args.get(3))?,
                    of: index(args.get(4))?,
                }
            }
            "said" => Part::Said(Said {
                text: text(args.first())?,
                is_plain: flag(1),
                is_long: flag(2),
                highlights: highlights(args.get(3)),
                marks: marks(args.get(4)),
            }),
            _ => return None,
        })
    }

    /// Its text, for somebody who has no window.
    pub fn plain(&self) -> String {
        match self {
            Part::Found { text, from, .. } if from.is_empty() => text.clone(),
            Part::Found { text, from, .. } => format!("{text} ({from})"),
            Part::Fixes { titles, .. } => titles.join("\n"),
            Part::Give => GIVE.to_owned(),
            Part::Said(said) => said.text.clone(),
            Part::Call {
                form,
                about,
                argument,
                ..
            } => {
                let argument = argument.as_ref().map(|(at, name)| {
                    let about = about.get(*at).map_or("", |said| &said.text);
                    format!("\n{}: {about}", &form[name.clone()])
                });
                form.clone() + &argument.unwrap_or_default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_reaches_no_letter_beside_it_and_its_marks_stay_right() {
        let mark = Value::Array(vec![7.into(), 10.into(), 0.into()]);
        let said = Value::Array(vec![
            "said".into(),
            "a\u{1b}[\u{202e}\nlet".into(),
            false.into(),
            false.into(),
            Value::Array(Vec::new()),
            Value::Array(vec![mark]),
        ]);
        let place = Value::Array(vec![1.into(), 2.into(), 3.into(), 1.into()]);
        let args = [5.into(), false.into(), place, Value::Array(vec![said])];
        let card = Card::read(&args).unwrap();
        let [Part::Said(said)] = &card.parts[..] else {
            panic!("{card:?}");
        };
        assert_eq!(said.text, "a [\u{200b}\nlet");
        assert_eq!(&said.text[said.marks[0].0.clone()], "let");
        // From a newer server.
        assert_eq!(Card::read(&[5.into(), "x".into()]), None);
    }
}
