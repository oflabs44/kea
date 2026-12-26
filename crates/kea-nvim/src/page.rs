//! What the window needs to draw a Markdown file as a page. `page.lua` sends it, one event for each part of it, and the
//! server passes these on. A client that comes later gets all of it again ([`Page::events`]).

use std::collections::BTreeMap;
use std::ops::Range;

use kea_protocol::client::Highlight;
use rmpv::Value;

use crate::card::{self, index, list, text};
use crate::screen::event;

/// The event: a window, which part, and its values.
pub const PAGE: &str = "kea_page";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub lines: Vec<String>,
    /// It grows with each change of the lines, and no other page has the same. 0: the lines are not here yet.
    pub tick: u64,
    /// The last values of each other part, by its name.
    parts: BTreeMap<String, Vec<Value>>,
}

/// The cursor. All of it counts from 0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct At {
    pub line: usize,
    pub byte: usize,
    pub selects: Selects,
    /// The other end of the selection.
    pub other: (usize, usize),
    /// It went by half a page, and the page goes with it.
    pub jumps: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Selects {
    #[default]
    Nothing,
    Letters,
    Lines,
}

/// A comment of the person on a part of the text. All of it counts from 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Commented {
    /// Its last line, and the byte after its last letter there.
    pub end: (usize, usize),
    pub text: String,
    pub is_gone: bool,
    /// Where its words begin. `None`: it is about whole lines.
    pub words: Option<(usize, usize)>,
}

/// Of the code in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Colours {
    pub highlights: Vec<Highlight>,
    /// Bytes of the text, and which highlight they have.
    pub marks: Vec<(Range<usize>, usize)>,
}

/// What the window says of the page that it draws, for `page_ahead` in `page.lua`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ahead {
    pub tick: u64,
    /// Half of the page, in points.
    pub half: f32,
    pub has_start: bool,
    pub has_end: bool,
    /// The first and the last line of the file that `lines` and `shown` tell of.
    pub first: usize,
    pub last: usize,
    pub lines: Vec<PageLine>,
    /// A line of the file, and from which byte to before which one it shows there.
    pub shown: Vec<(usize, Range<usize>)>,
}

/// A line as one sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLine {
    /// The line of the file and the byte where it begins, and where the cursor goes in it.
    pub starts: (usize, usize),
    pub to: (usize, usize),
    /// How far down, in points.
    pub y: f32,
}

impl Page {
    /// `args`: what comes after the window.
    pub(crate) fn takes(&mut self, args: &[Value]) {
        let [Value::String(name), args @ ..] = args else {
            return;
        };
        let name = name.as_str().unwrap_or_default();
        if name == "on" {
            *self = Page::default();
        }
        if name != "text" {
            self.parts.insert(name.to_owned(), args.to_vec());
            return;
        }
        let [tick, from, gone] = [0, 1, 2].map(|at| index(args.get(at)).unwrap_or(0));
        let from = from.min(self.lines.len());
        let to = from.saturating_add(gone).min(self.lines.len());
        let lines = list(args.get(3)).iter();
        let lines = lines.map(|line| text(Some(line)).unwrap_or_default());
        self.lines.splice(from..to, lines);
        // The cursor comes with it, so nobody draws one of them without the other.
        if let Some(at) = args.get(4) {
            self.parts.insert("at".to_owned(), vec![at.clone()]);
        }
        self.tick = tick as u64;
    }

    /// All of it, for a client that has nothing.
    pub(crate) fn events(&self, window: u64) -> Vec<Value> {
        let part = |name: &str, values: &[Value]| {
            event(PAGE, [&[window.into(), name.into()], values].concat())
        };
        let lines = self.lines.iter().map(|line| Value::from(line.as_str()));
        let text = [self.tick.into(), 0.into(), 0.into(), lines.collect()];
        // It clears what is there, so it comes first.
        let on = part("on", self.part("on"));
        let others = self.parts.iter().filter(|(name, _)| *name != "on");
        let others = others.map(|(name, values)| part(name, values));
        [on, part("text", &text)]
            .into_iter()
            .chain(others)
            .collect()
    }

    fn part(&self, name: &str) -> &[Value] {
        self.parts.get(name).map_or(&[], Vec::as_slice)
    }

    /// The row of the cursor in the pane when somebody turned the page on.
    pub fn from(&self) -> usize {
        index(self.part("on").first()).unwrap_or(0)
    }

    /// The number of its first text. Another one is another page, also in the same window.
    pub fn began(&self) -> u64 {
        self.part("on").get(1).and_then(Value::as_u64).unwrap_or(0)
    }

    pub fn at(&self) -> At {
        let at = list(self.part("at").first());
        let [line, byte, other, other_byte] =
            [0, 1, 3, 4].map(|nth| index(at.get(nth)).unwrap_or(0));
        At {
            line,
            byte,
            selects: match at.get(2).and_then(Value::as_str) {
                Some("v") => Selects::Letters,
                Some("V") => Selects::Lines,
                _ => Selects::Nothing,
            },
            other: (other, other_byte),
            jumps: at.get(5).and_then(Value::as_bool) == Some(true),
        }
    }

    /// The matches of the search near the cursor: line, first byte, and length.
    pub fn found(&self) -> Vec<[usize; 3]> {
        let found = list(self.part("found").first()).iter();
        let three = |one: &Value| {
            let [line, byte, len] = [0, 1, 2].map(|at| index(list(Some(one)).get(at)));
            Some([line?, byte?, len?])
        };
        found.filter_map(three).collect()
    }

    pub fn comments(&self) -> Vec<Commented> {
        let one = |one: &Value| {
            let [line, byte, says, gone, first, from, whole] = &list(Some(one))[..] else {
                return None;
            };
            let at = |value| index(Some(value));
            Some(Commented {
                end: (at(line)?, at(byte)?),
                text: text(Some(says))?,
                is_gone: gone.as_bool()?,
                words: match whole.as_bool()? {
                    true => None,
                    false => Some((at(first)?, at(from)?)),
                },
            })
        };
        let all = list(self.part("comments").first()).iter();
        all.filter_map(one).collect()
    }

    /// `None`: they are of an older text.
    pub fn colours(&self) -> Option<Colours> {
        let [tick, highlights, marks] = self.part("colours") else {
            return None;
        };
        (tick.as_u64() == Some(self.tick)).then(|| Colours {
            highlights: card::highlights(Some(highlights)),
            marks: card::marks(Some(marks)),
        })
    }
}

impl Ahead {
    pub fn args(&self, window: u64) -> Vec<Value> {
        let index = |at: usize| Value::from(at as u64);
        let line = |line: &PageLine| {
            let (from, to) = (line.starts, line.to);
            let at = [from.0, from.1, to.0, to.1].map(index);
            Value::Array([&at[..], &[line.y.into()]].concat())
        };
        let shown = self.shown.iter();
        let shown = shown.flat_map(|(line, at)| [*line, at.start, at.end].map(index));
        vec![
            window.into(),
            self.tick.into(),
            self.half.into(),
            self.has_start.into(),
            self.has_end.into(),
            index(self.first),
            index(self.last),
            self.lines.iter().map(line).collect(),
            shown.collect(),
        ]
    }
}
