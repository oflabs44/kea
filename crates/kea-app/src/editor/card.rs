//! The card at a word: what is wrong there, what one can do about it, and what the language servers say.
//!
//! How a text is laid out and measured is adapted from Kea v1 (`src/popup.rs`, see `NOTICE.md`).

use std::cell::Cell;
use std::ops::Range;

use kea_client::{Highlight, PaneId};
use kea_nvim::card::{Card, GIVE, Part, Severity};
use kea_nvim::input::Input;
use rune::text::{Link, RichLayoutOptions, advance, measure, measure_with};
use rune::{
    Color, Cursor, El, ScrollSpec, Span, TextDecoration, TextStyle, Tx, WheelEvent, col, el, rich,
    row, text,
};

use super::gutter;
use super::look::{Look, Mark as Sign, readable};
use super::markdown::{Block, Mark, Sign as Before, Text, read};
use super::page::Laid;
use crate::draw::{floating, rgb};
use crate::ground;
use crate::layout::{LINE, Rect, round};
use crate::links::{self, Base};
use crate::machine::On;
use crate::panel::{LINE_HEIGHT, PAD, one_of};
use crate::shortcuts::InList;
use crate::theme::{CODE, Theme};
use crate::window::Window;

/// A line of a text has so many letters at most, and code has more room.
const LETTERS: f32 = 72.0;
const WIDE: f32 = 640.0;
/// Beside a menu.
const SLIM: f32 = 220.0;
const MIDDLE: f32 = 440.0;
/// Then it scrolls.
const HIGH: f32 = 380.0;
/// Longer than any card, so it goes to the end.
const END: f32 = 1e6;
/// So many blocks of a text. The window draws all of them.
const MOST: usize = 500;
/// Between two blocks, and between two items of a list.
const GAP: f32 = 9.0;
const NEAR: f32 = 3.0;
/// Around all of a part.
const ABOVE: f32 = 9.0;
/// For each list, and for the sign of a diagnostic.
const INDENT: f32 = 18.0;
/// The dot of a list, and what is between a sign of a list and its words.
const DOT: f32 = 5.0;
const BEFORE: f32 = 6.0;
/// Of a task.
const BOX: f32 = 13.0;
/// It stays so far from the edges of the window, and from its word.
pub const EDGE: f32 = 8.0;
pub const BESIDE: f32 = 3.0;

/// The card that is open.
pub struct Shown {
    pub card: Card,
    parts: Vec<Drawn>,
    /// What Enter does, when there is something that one can do.
    at: usize,
    stand: Cell<Option<Stand>>,
    /// The call, and what it and the menu of a completion covered since it is there.
    taken: Cell<Option<(Rect, Rect)>>,
}

/// What a row of the card does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Does {
    /// The fix with this number.
    Fix(usize),
    /// An agent gets what is wrong.
    Give,
}

enum Drawn {
    Found {
        severity: Severity,
        says: Text,
        from: usize,
    },
    /// A row that one can take, and its name.
    Row(Does, String),
    Said(Vec<Block>, Vec<Highlight>),
    Call(Call),
}

/// The function that one calls.
struct Call {
    form: String,
    /// What is known about each argument, as a [`Drawn::Said`].
    about: Vec<Drawn>,
    /// The one that the cursor is at.
    argument: Option<(usize, Range<usize>)>,
    /// `2 of 5`, when it has several forms.
    count: String,
}

/// Where it stands. A card of a word never goes to the other side, and what comes later goes below what one sees.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stand {
    Below { x: f32, top: f32 },
    Above { x: f32, bottom: f32, height: f32 },
}

/// Where the mouse is, in seconds on the clock of the window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Pointer {
    /// Not over the text, or somebody typed since it moved.
    #[default]
    Away,
    /// On this cell since then. After [`RESTS`], Neovim hears of it.
    Rests {
        cell: (u16, u16),
        since: f64,
    },
    /// Neovim heard of this cell, and a card can be there.
    Told {
        cell: (u16, u16),
    },
    OnCard,
    /// It left the word and its card, and can come back until [`LEAVES`] is over.
    Leaves {
        cell: Option<(u16, u16)>,
        since: f64,
    },
}

const RESTS: f64 = 0.5;
const LEAVES: f64 = 0.3;

impl Pointer {
    /// It is over this cell of the text now. `card`: the one that is open.
    pub fn moves(self, cell: Option<(u16, u16)>, card: Option<&Card>, now: f64) -> Pointer {
        let on_word = |(row, col): (u16, u16)| {
            card.is_some_and(|card| {
                let (from, to) = card.cols;
                card.rows.0 == usize::from(row) && (from..=to).contains(&usize::from(col))
            })
        };
        match (self, cell) {
            // What is below the card hears it too.
            (Pointer::OnCard, _) => self,
            (Pointer::Rests { cell: before, .. }, Some(cell)) if before == cell => self,
            (Pointer::Away | Pointer::Rests { .. }, Some(cell)) => {
                Pointer::Rests { cell, since: now }
            }
            (Pointer::Away | Pointer::Rests { .. }, None) => Pointer::Away,
            (Pointer::Told { cell: before }, Some(cell)) if before == cell => self,
            (Pointer::Told { .. } | Pointer::Leaves { .. }, Some(cell)) if on_word(cell) => {
                Pointer::Told { cell }
            }
            (Pointer::Told { .. }, cell) => Pointer::Leaves { cell, since: now },
            (Pointer::Leaves { since, .. }, cell) => Pointer::Leaves { cell, since },
        }
    }

    pub fn on_card(self, is_there: bool, now: f64) -> Pointer {
        match self {
            _ if is_there => Pointer::OnCard,
            Pointer::OnCard => Pointer::Leaves {
                cell: None,
                since: now,
            },
            other => other,
        }
    }

    /// When [`Pointer::look`] has something to do.
    pub fn next(self) -> Option<f64> {
        match self {
            Pointer::Rests { since, .. } => Some(since + RESTS),
            Pointer::Leaves { since, .. } => Some(since + LEAVES),
            Pointer::Away | Pointer::Told { .. } | Pointer::OnCard => None,
        }
    }

    /// What Neovim hears now, and when to look again.
    pub fn look(&mut self, now: f64) -> (Option<Input>, Option<f64>) {
        match *self {
            Pointer::Rests { cell, since } if now >= since + RESTS => {
                *self = Pointer::Told { cell };
                (Some(Input::Hover(Some(cell))), None)
            }
            Pointer::Leaves { cell, since } if now >= since + LEAVES => {
                *self = cell.map_or(Pointer::Away, |cell| Pointer::Rests { cell, since });
                (Some(Input::Hover(None)), self.next())
            }
            _ => (None, self.next()),
        }
    }
}

/// What becomes of a key.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// It is for Neovim, which closes the card.
    Passes,
    Scrolls(f32),
    Pages(i32),
    /// Another row is the chosen one.
    Chooses(usize),
    Takes(Does),
    /// Its key can be another one than Escape.
    Closes,
}

impl Shown {
    pub fn new(card: Card, before: Option<Shown>) -> Shown {
        let parts = card.parts.iter().flat_map(Drawn::of).collect();
        let same = before.filter(|before| before.card.number == card.number);
        let (at, stand, taken) = same.map_or((0, None, None), |same| {
            (same.at, same.stand.get(), same.taken.get())
        });
        Shown {
            card,
            parts,
            at,
            stand: Cell::new(stand),
            taken: Cell::new(taken),
        }
    }

    fn rows(&self) -> impl Iterator<Item = Does> {
        self.parts.iter().filter_map(|part| match part {
            Drawn::Row(does, _) => Some(*does),
            _ => None,
        })
    }

    /// `does`: what the key does in a list.
    pub fn hears(&mut self, does: Option<InList>, line: f32) -> Heard {
        let Some(does) = does.filter(|_| self.card.is_entered) else {
            return Heard::Passes;
        };
        let all = self.rows().count();
        match does {
            InList::Next | InList::Into if all > 0 => self.at = (self.at + 1).min(all - 1),
            InList::Previous if all > 0 => self.at = self.at.saturating_sub(1),
            InList::Next | InList::Into => return Heard::Scrolls(line),
            InList::Previous => return Heard::Scrolls(-line),
            InList::PageDown => return Heard::Pages(1),
            InList::PageUp => return Heard::Pages(-1),
            InList::HalfDown => return Heard::Scrolls(HIGH / 2.0),
            InList::HalfUp => return Heard::Scrolls(-HIGH / 2.0),
            InList::First => return Heard::Scrolls(-END),
            InList::Last => return Heard::Scrolls(END),
            InList::Take | InList::TakeBeside => {
                return self.rows().nth(self.at).map_or(Heard::Passes, Heard::Takes);
            }
            InList::Close => return Heard::Closes,
        }
        Heard::Chooses(self.at)
    }

    pub fn key(&self) -> String {
        format!("card-{}", self.card.number)
    }

    /// `word`: its place in the window, which has this size. `menu`: that of the menu of a completion.
    pub fn view(
        &self,
        id: On<PaneId>,
        word: Rect,
        menu: Option<Rect>,
        window: (f32, f32),
        links: Option<&Base>,
        theme: &Theme,
    ) -> El {
        let theme = &theme.on(&theme.grounds.floats);
        let most = WIDE.min(window.0 - 2.0 * EDGE);
        let natural = self.parts.iter().map(|part| part.width(theme));
        let width = natural.fold(0.0, f32::max) + 2.0 * PAD;
        let width = width.min(most).max(most.min(160.0)).ceil();
        let (body, height) = self.body(id, width, links, theme);
        let call = self.parts.iter().find_map(|part| match part {
            Drawn::Call(call) => Some(call),
            _ => None,
        });
        // On the side of the menu, it stands behind it. The menu comes and goes with each word, and the card stays.
        let word = match &call {
            Some(_) => {
                let before = self
                    .taken
                    .get()
                    .filter(|(own, _)| (own.x, own.y) == (word.x, word.y));
                let taken = [menu, before.map(|(_, taken)| taken)];
                let taken = taken.into_iter().flatten().fold(word, |all, one| {
                    let y = all.y.min(one.y);
                    let h = (all.y + all.h).max(one.y + one.h) - y;
                    Rect { y, h, ..word }
                });
                self.taken.set(Some((word, taken)));
                taken
            }
            None => word,
        };
        let stand = self.stand.get().filter(|_| call.is_none());
        let stand = stand.unwrap_or_else(|| {
            // It is above the line that one types in, and the menu is below. From argument to argument, it has the room
            // of the longest one, so the function stays where it is.
            let room = call.map(|call| call.height(width, theme) + 2.0 * LINE);
            // What comes later can be wider, and then the card does not move.
            let is_whole = matches!(self.parts.last(), Some(Drawn::Said(..) | Drawn::Call(_)));
            let wide = if is_whole { width } else { most };
            let x = (word.x - PAD)
                .min(window.0 - EDGE - wide - LINE)
                .max(EDGE)
                .round();
            let below = window.1 - EDGE - (word.y + word.h + BESIDE);
            let above = word.y - BESIDE - EDGE;
            let is_below = match room {
                Some(room) => room > above,
                None => height + 2.0 * LINE <= below || below >= above,
            };
            match is_below {
                true => Stand::Below {
                    x,
                    top: (word.y + word.h + BESIDE).round(),
                },
                false => Stand::Above {
                    x,
                    bottom: (word.y - BESIDE).round(),
                    height: (room.map_or(height, |room| room - 2.0 * LINE))
                        .min(HIGH)
                        .min(above - 2.0 * LINE)
                        .floor(),
                },
            }
        });
        self.stand.set(Some(stand));
        let (x, top, tall) = match stand {
            Stand::Below { x, top } => {
                let room = window.1 - EDGE - top - 2.0 * LINE;
                (
                    x,
                    top,
                    height.min(HIGH).min(room).max(theme.font.line_height),
                )
            }
            Stand::Above {
                x,
                bottom,
                height: room,
            } => (x, bottom - room - 2.0 * LINE, room.min(height)),
        };
        if call.is_some() && top + tall > window.1 - EDGE {
            // The menu leaves no room for it.
            return el();
        }
        let width = width.min(window.0 - EDGE - x).max(1.0);
        let label = call.map_or("About this word", |_| "The arguments of this call");
        let place = Rect {
            x,
            y: top,
            w: width,
            h: tall,
        };
        self.framed(id, body, height, place, label, theme)
    }

    /// Beside the menu of a completion, which is here, or nothing where the window has no room for it.
    pub fn beside(
        &self,
        id: On<PaneId>,
        menu: Rect,
        is_below: bool,
        window: (f32, f32),
        theme: &Theme,
    ) -> Option<El> {
        let right = window.0 - EDGE - (menu.x + menu.w + BESIDE) - 2.0 * LINE;
        let left = menu.x - BESIDE - EDGE - 2.0 * LINE;
        let is_right = right >= SLIM || right >= left;
        let room = if is_right { right } else { left };
        if room < SLIM {
            return None;
        }
        let natural = self.parts.iter().map(|part| part.width(theme));
        let width = natural.fold(0.0, f32::max) + 2.0 * PAD;
        let width = width.clamp(SLIM, room.min(MIDDLE)).ceil();
        let (body, height) = self.body(id, width, None, theme);
        let (x, end) = match is_right {
            true => (menu.x + menu.w + BESIDE, menu.y + menu.h),
            false => (menu.x - BESIDE - width - 2.0 * LINE, menu.y + menu.h),
        };
        // It never goes over the line that one types in.
        let room = if is_below {
            window.1 - EDGE - menu.y
        } else {
            end - EDGE
        };
        let tall = height.min(HIGH).min(room - 2.0 * LINE);
        let y = if is_below {
            menu.y
        } else {
            end - tall - 2.0 * LINE
        };
        let place = Rect {
            x,
            y,
            w: width,
            h: tall,
        };
        Some(self.framed(id, body, height, place, "About the chosen row", theme))
    }

    /// `place`: inside its lines. `height`: of all its text.
    fn framed(
        &self,
        id: On<PaneId>,
        body: El,
        height: f32,
        Rect {
            x,
            y: top,
            w: width,
            h: tall,
        }: Rect,
        label: &'static str,
        theme: &Theme,
    ) -> El {
        let key = self.key();
        let body = body.key(key.clone()).h(tall).selection_group(true);
        let body = match tall < height {
            // The text fades where more of it is.
            true => body
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(LINE_HEIGHT),
            false => body,
        };
        let card = el()
            .role("dialog")
            .label(label)
            .absolute(x, top)
            .size(width + 2.0 * LINE, tall + 2.0 * LINE)
            .padding(LINE)
            .on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| {
                s.hover_card(id, is_there, tx);
            })
            // Neither goes to the text below it.
            .on_press(|_: &mut Window, _: &mut Tx| {})
            .on_wheel(move |_: &mut Window, _: WheelEvent, tx: &mut Tx| {
                tx.forward_wheel_to(key.clone());
                false
            })
            .child(body);
        floating(card, theme)
    }

    fn body(&self, id: On<PaneId>, width: f32, links: Option<&Base>, theme: &Theme) -> (El, f32) {
        let mut body = col().w(width);
        let mut height = 0.0;
        let mut nth = 0;
        for (at, part) in self.parts.iter().enumerate() {
            let is_row = matches!(part, Drawn::Row(..));
            let follows = at
                .checked_sub(1)
                .map(|at| matches!(self.parts[at], Drawn::Row(..)));
            // Rows of a list touch, and a line divides what is not of one kind.
            if follows.is_some_and(|before| !(before && is_row)) {
                body = body.child(line(theme));
                height += LINE;
            }
            let (part, tall) = match part {
                Drawn::Row(does, name) => {
                    let is_chosen = self.card.is_entered && nth == self.at;
                    let key = format!("fix-{nth}");
                    nth += 1;
                    (
                        self.row(id, *does, name, is_chosen, theme).key(key),
                        LINE_HEIGHT,
                    )
                }
                part => part.view(width, links, theme),
            };
            body = body.child(part);
            height += tall;
        }
        (body, height)
    }

    fn row(&self, id: On<PaneId>, does: Does, name: &str, is_chosen: bool, theme: &Theme) -> El {
        let card = self.card.number;
        let says = text(name.to_owned()).font(theme.font).color(rgb(theme.ink));
        let line = row().role("button").label(name.to_owned());
        let line = line.cursor(Cursor::Pointer);
        let line = line.on_press(move |s: &mut Window, tx: &mut Tx| s.take_fix(id, card, does, tx));
        one_of(line, is_chosen, theme).child(says.min_w(0.0).truncate())
    }
}

/// From edge to edge.
fn line(theme: &Theme) -> El {
    ground::across(theme)
}

impl Drawn {
    fn of(part: &Part) -> Vec<Drawn> {
        match part {
            Part::Found {
                severity,
                text,
                from,
            } => {
                let words = text.trim_end();
                let space = if from.is_empty() { "" } else { "  " };
                let says = Text {
                    text: format!("{words}{space}{from}"),
                    ..Text::default()
                };
                vec![Drawn::Found {
                    severity: *severity,
                    says,
                    from: words.len(),
                }]
            }
            Part::Fixes { first, titles } => {
                let titles = titles.iter().enumerate();
                let titles =
                    titles.map(|(at, title)| Drawn::Row(Does::Fix(first + at), title.clone()));
                titles.collect()
            }
            Part::Give => vec![Drawn::Row(Does::Give, GIVE.to_owned())],
            Part::Said(said) => {
                let mut blocks = match said.is_plain {
                    true => vec![Block::Text(Text {
                        text: said.text.clone(),
                        ..Text::default()
                    })],
                    false => read(&said.text, &said.marks),
                };
                let is_long = said.is_long || blocks.len() > MOST;
                blocks.truncate(MOST);
                if is_long {
                    blocks.push(Block::Text(Text {
                        text: "This text goes on, and Kea shows only its first part.".to_owned(),
                        ..Text::default()
                    }));
                }
                vec![Drawn::Said(blocks, said.highlights.clone())]
            }
            Part::Call {
                form,
                about,
                argument,
                nth,
                of,
            } => vec![Drawn::Call(Call {
                form: form.clone(),
                about: (about.iter())
                    .flat_map(|said| match said.text.is_empty() {
                        true => vec![Drawn::Said(Vec::new(), Vec::new())],
                        false => Drawn::of(&Part::Said(said.clone())),
                    })
                    .collect(),
                argument: argument.clone(),
                count: match of {
                    0 | 1 => String::new(),
                    _ => format!("  {nth} of {of}"),
                },
            })],
        }
    }

    /// Of all its lines, where none is cut.
    fn width(&self, theme: &Theme) -> f32 {
        let most = letters(theme.font);
        let of = |says: &Text| {
            let (width, _) = measure(&says.text, &spans(says, theme), font(says, theme), None);
            width.min(most)
        };
        match self {
            Drawn::Found { says, .. } => INDENT + of(says),
            Drawn::Row(_, name) => advance(name, theme.font).min(most),
            Drawn::Said(blocks, _) => (blocks.iter())
                .map(|block| match block {
                    Block::Text(says) => indent(says) + of(says),
                    Block::Code { text, depth, .. } => {
                        let (width, _) = measure(text, &[], code(theme), None);
                        *depth as f32 * INDENT + width
                    }
                    // It takes what there is.
                    Block::Table(_) => most,
                    Block::Picture(says) => of(says),
                    Block::Line(_) => 0.0,
                })
                .fold(0.0, f32::max),
            Drawn::Call(call) => {
                let (form, _) = measure(&call.text(), &[], code(theme), None);
                let about = call.about.iter().map(|about| about.width(theme));
                about.fold(form, f32::max)
            }
        }
    }

    /// With its height.
    fn view(&self, width: f32, links: Option<&Base>, theme: &Theme) -> (El, f32) {
        let part = col().w_full().py(ABOVE);
        let room = width - 2.0 * PAD;
        match self {
            Drawn::Found {
                severity,
                says,
                from,
            } => {
                let quiet = Span::new(*from, says.text.len()).color(rgb(theme.quiet));
                let (words, tall) = words(says, vec![quiet], room - INDENT, links, theme);
                let place = row().size(INDENT, theme.font.line_height).items_center();
                let line = row().px(PAD).items_start();
                let line = line.child(place.child(sign(*severity, theme))).child(words);
                (part.child(line), tall + 2.0 * ABOVE)
            }
            Drawn::Said(blocks, highlights) => {
                let looks = highlights.iter().map(|one| Look::named(one, theme));
                let looks: Vec<_> = looks.collect();
                let mut part = part;
                let mut height = 2.0 * ABOVE;
                for (at, block) in blocks.iter().enumerate() {
                    let gap = match (at.checked_sub(1).map(|at| &blocks[at]), block) {
                        (None, _) => 0.0,
                        (Some(Block::Text(before)), Block::Text(says)) if is_near(before, says) => {
                            NEAR
                        }
                        _ => GAP,
                    };
                    let (block, tall) = match block {
                        Block::Table(rows) => {
                            let table = Laid::table(rows, 0.0, (room, room), theme.font, theme);
                            let tall = table.height;
                            (
                                row().px(PAD).child(table.view(&[], None, links, theme)),
                                tall,
                            )
                        }
                        Block::Text(says) | Block::Picture(says) => {
                            let before = indent(says);
                            let (words, tall) =
                                words(says, Vec::new(), room - before, links, theme);
                            let line = row().px(PAD).pl(PAD + says.depth as f32 * INDENT);
                            let line = line.children(
                                says.sign
                                    .as_ref()
                                    .map(|sign| item(sign, theme.font, INDENT, theme)),
                            );
                            (line.child(words), tall)
                        }
                        Block::Code {
                            text, marks, depth, ..
                        } => {
                            let before = *depth as f32 * INDENT;
                            let marks = marks.iter().filter_map(|(at, look)| {
                                painted(looks.get(*look)?, at.start, at.end, theme)
                            });
                            let mut spans = vec![Span::new(0, text.len()).color(rgb(theme.ink))];
                            spans.extend(marks);
                            let (code, tall) = laid(text, spans, code(theme), room - before);
                            (row().px(PAD).pl(PAD + before).child(code), tall)
                        }
                        Block::Line(_) => (line(theme), LINE),
                    };
                    part = part.child(block.mt(gap));
                    height += gap + tall;
                }
                (part, height)
            }
            Drawn::Call(call) => {
                let (form, tall) = call.form(room, theme);
                let part = col().w_full().pt(ABOVE);
                let part = part.child(row().px(PAD).child(form));
                match call.argument.as_ref().and_then(|(at, _)| call.about(*at)) {
                    Some(about) => {
                        let (about, more) = about.view(width, links, theme);
                        (part.child(about), ABOVE + tall + more)
                    }
                    None => (part.pb(ABOVE), tall + 2.0 * ABOVE),
                }
            }
            Drawn::Row(..) => (el(), 0.0),
        }
    }
}

impl Call {
    fn text(&self) -> String {
        format!("{}{}", self.form, self.count)
    }

    /// What is known about this argument.
    fn about(&self, at: usize) -> Option<&Drawn> {
        let about = self.about.get(at)?;
        matches!(about, Drawn::Said(blocks, _) if !blocks.is_empty()).then_some(about)
    }

    fn form(&self, room: f32, theme: &Theme) -> (El, f32) {
        let text = self.text();
        let mut spans = vec![Span::new(0, text.len()).color(rgb(theme.quiet))];
        let argument = self.argument.iter();
        let argument = argument.map(|(_, at)| Span::new(at.start, at.end));
        spans.extend(argument.map(|span| span.color(rgb(theme.ink)).bold()));
        laid(&text, spans, code(theme), room)
    }

    /// With the argument that needs the most room.
    fn height(&self, width: f32, theme: &Theme) -> f32 {
        let about = (0..self.about.len()).filter_map(|at| self.about(at));
        let about = about.map(|about| about.view(width, None, theme).1);
        let (_, form) = self.form(width - 2.0 * PAD, theme);
        ABOVE + form + about.fold(ABOVE, f32::max)
    }
}

pub fn letters(font: TextStyle) -> f32 {
    const SOME: &str = "a line of a text that has many letters";
    advance(SOME, font) / SOME.len() as f32 * LETTERS
}

/// As the text of an editor, with less room between the rows.
fn code(theme: &Theme) -> TextStyle {
    theme
        .text
        .lh(theme.font.line_height.max(theme.text.size * 1.4).round())
}

fn font(says: &Text, theme: &Theme) -> TextStyle {
    if says.level > 0 {
        theme.strong
    } else {
        theme.font
    }
}

fn indent(says: &Text) -> f32 {
    (says.depth + usize::from(says.sign.is_some())) as f32 * INDENT
}

/// The items of a list, and rows with the same tag, such as `@param`, when each is one line.
fn is_near(before: &Text, says: &Text) -> bool {
    let is_item = says.sign.is_some() && (before.sign.is_some() || before.depth > 0);
    let is_short = !before.text.contains('\n');
    is_item || is_short && tag(says).is_some_and(|own| tag(before) == Some(own))
}

/// The tag that it begins with, as TypeScript writes them: `*@param*`.
fn tag(says: &Text) -> Option<&str> {
    let (at, mark) = says.marks.first()?;
    let is_tag = *mark == Mark::Slanted && at.start == 0 && says.text.starts_with('@');
    is_tag.then(|| &says.text[at.clone()])
}

/// What stands before an item of a list, close to its words, which begin at `width`.
pub fn item(sign: &Before, font: TextStyle, width: f32, theme: &Theme) -> El {
    let quiet = rgb(theme.quiet);
    let place = row().size(width, font.line_height).pr(BEFORE);
    place.items_center().justify_end().child(match sign {
        Before::Dot => el().size(DOT, DOT).radius(DOT / 2.0).fill(quiet),
        Before::Task(false) => el().size(BOX, BOX).radius(round::TICK).border(LINE, quiet),
        Before::Task(true) => {
            let tick = text("\u{2713}").font(font.lh(BOX));
            let place = el()
                .size(BOX, BOX)
                .radius(round::TICK)
                .fill(rgb(theme.active))
                .center();
            place.child(tick.color(rgb(theme.surface)))
        }
        Before::Number(number) => text(format!("{number}.")).font(font).color(quiet).nowrap(),
    })
}

pub fn painted(look: &Look, from: usize, to: usize, theme: &Theme) -> Option<Span> {
    let color = readable(look.color?, theme.floats, theme.ink);
    let span = Span::new(from, to).color(rgb(color));
    let span = if look.is_bold() { span.bold() } else { span };
    Some(if look.is_italic() {
        span.italic()
    } else {
        span
    })
}

fn spans(says: &Text, theme: &Theme) -> Vec<Span> {
    let marks = says.marks.iter().map(|(at, mark)| {
        let span = Span::new(at.start, at.end);
        match mark {
            Mark::Strong => span.bold(),
            Mark::Slanted if says.text[at.start..].starts_with('@') => span.color(rgb(theme.quiet)),
            Mark::Slanted => span.italic(),
            Mark::Struck => span.color(rgb(theme.quiet)),
            Mark::Code => span.mono().size(theme.font.size * CODE),
            // Only a message has it.
            Mark::Ground => span,
        }
    });
    let link: Color = rgb(theme.active);
    let links = says.links.iter();
    let links = links.map(|(at, _)| Span::new(at.start, at.end).color(link));
    marks.chain(links).collect()
}

fn words(
    says: &Text,
    more: Vec<Span>,
    room: f32,
    links: Option<&Base>,
    theme: &Theme,
) -> (El, f32) {
    let width = room.min(letters(theme.font));
    let mut all = spans(says, theme);
    all.extend(more);
    let (mut words, tall) = laid(&says.text, all, font(says, theme), width);
    words = words.color(rgb(theme.ink));
    for (at, url) in &says.links {
        // The colour alone is close to that of the text in some themes.
        words = words
            .link(Link::new(at.clone(), url.clone()).help(url.clone()))
            .text_decoration(TextDecoration::underline(at.clone()).color(rgb(theme.active)));
    }
    let mut words = words.on_link(move |s: &mut Window, url, tx| s.open_link(url, tx));
    if let Some(base) = links {
        let named = says.files.iter().chain(&says.quiet);
        words = links::mark(words, &says.text, &says.links, named, base, theme);
    }
    (words, tall)
}

/// A word that is longer than a line breaks, so nothing is cut off.
fn laid(says: &str, spans: Vec<Span>, font: TextStyle, width: f32) -> (El, f32) {
    let width = width.max(1.0).ceil();
    let wraps = RichLayoutOptions::new().wrap_anywhere();
    let (_, height) = measure_with(says, &spans, font, Some(width), wraps);
    let says = rich(says.to_owned(), spans).font(font).w(width);
    (says.wrap_anywhere().selectable(true), height)
}

/// The one that the gutter has too, in the same colour.
fn sign(severity: Severity, theme: &Theme) -> El {
    let (mark, group) = match severity {
        Severity::Error => (Sign::Error, "DiagnosticError"),
        Severity::Warning => (Sign::Warning, "DiagnosticWarn"),
        Severity::Information => (Sign::Information, "DiagnosticInfo"),
        Severity::Hint => (Sign::Hint, "DiagnosticHint"),
    };
    let color = Look::of_group(group, theme).color.unwrap_or(theme.ink);
    gutter::sign(mark, color)
}

#[cfg(test)]
mod tests {
    use kea_nvim::card::Said;

    use super::*;

    const CELL: (u16, u16) = (3, 10);
    const FAR: (u16, u16) = (9, 1);

    fn card(number: u64, parts: Vec<Part>) -> Card {
        Card {
            number,
            is_entered: true,
            rows: (3, 3),
            cols: (8, 12),
            parts,
        }
    }

    fn found(lines: usize) -> Part {
        Part::Found {
            severity: Severity::Error,
            text: "bad\n".repeat(lines),
            from: "test B1".to_owned(),
        }
    }

    #[test]
    fn a_mouse_that_rests_asks_once_and_can_go_from_the_word_into_its_card() {
        let open = card(1, Vec::new());
        let mut pointer = Pointer::default().moves(Some(CELL), None, 0.0);
        assert_eq!(pointer.look(0.4), (None, Some(0.5)));
        // A hand that shakes on one letter rests.
        pointer = pointer.moves(Some(CELL), None, 0.45);
        assert_eq!(pointer.look(0.5).0, Some(Input::Hover(Some(CELL))));
        assert_eq!(pointer.look(9.0), (None, None));

        pointer = pointer.moves(Some((3, 12)), Some(&open), 10.0);
        assert_eq!(pointer, Pointer::Told { cell: (3, 12) });
        // Over what is between the two.
        pointer = pointer.moves(Some((4, 12)), Some(&open), 10.0);
        assert_eq!(pointer.look(10.2), (None, Some(10.3)));
        pointer = pointer.on_card(true, 10.2);
        pointer = pointer.moves(Some(FAR), Some(&open), 11.0);
        assert_eq!(pointer.look(20.0), (None, None));

        pointer = pointer
            .on_card(false, 20.0)
            .moves(Some(FAR), Some(&open), 20.1);
        assert_eq!(pointer.look(20.3), (Some(Input::Hover(None)), Some(20.5)));
        assert_eq!(pointer.look(20.5).0, Some(Input::Hover(Some(FAR))));
    }

    #[test]
    fn only_a_card_that_somebody_entered_takes_keys_and_only_those_of_a_list() {
        let mut shown = Shown::new(card(1, vec![found(1)]), None);
        assert_eq!(shown.hears(Some(InList::Next), 9.0), Heard::Scrolls(9.0));
        assert_eq!(shown.hears(Some(InList::Close), 9.0), Heard::Closes);
        assert_eq!(shown.hears(Some(InList::Take), 9.0), Heard::Passes);
        assert_eq!(shown.hears(None, 9.0), Heard::Passes);

        let fixes = Part::Fixes {
            first: 4,
            titles: vec!["a".to_owned(), "b".to_owned()],
        };
        let mut shown = Shown::new(card(1, vec![found(1), fixes, Part::Give]), None);
        assert_eq!(shown.hears(Some(InList::Next), 9.0), Heard::Chooses(1));
        assert_eq!(
            shown.hears(Some(InList::Take), 9.0),
            Heard::Takes(Does::Fix(5))
        );
        assert_eq!(shown.hears(Some(InList::Next), 9.0), Heard::Chooses(2));
        assert_eq!(shown.hears(Some(InList::Next), 9.0), Heard::Chooses(2));
        assert_eq!(
            shown.hears(Some(InList::Take), 9.0),
            Heard::Takes(Does::Give)
        );
        shown.card.is_entered = false;
        assert_eq!(shown.hears(Some(InList::Next), 9.0), Heard::Passes);
        // It can be a letter that Neovim waits for.
        assert_eq!(shown.hears(Some(InList::Close), 9.0), Heard::Passes);
    }

    #[test]
    fn it_never_covers_its_word_and_what_comes_later_does_not_move_it() {
        let theme = Theme::default();
        let id = crate::machine::HERE.on(PaneId(1));
        let word = |x: f32, y: f32| Rect {
            x,
            y,
            w: 40.0,
            h: 20.0,
        };
        let stands = |lines, word, before| {
            let shown = Shown::new(card(1, vec![found(lines)]), before);
            shown.view(id, word, None, (800.0, 600.0), None, &theme);
            (shown.stand.get().unwrap(), shown)
        };
        let (below, shown) = stands(1, word(100.0, 100.0), None);
        assert_eq!(
            below,
            Stand::Below {
                x: 86.0,
                top: 123.0
            }
        );
        assert_eq!(stands(90, word(100.0, 100.0), Some(shown)).0, below);
        // At the right and the lower edge.
        let (above, shown) = stands(3, word(780.0, 560.0), None);
        let Stand::Above { x, bottom, height } = above else {
            panic!("{above:?}");
        };
        assert!(bottom <= 560.0 && x + WIDE <= 800.0 && height < 100.0);
        assert_eq!(stands(90, word(780.0, 560.0), Some(shown)).0, above);
    }

    #[test]
    fn the_arguments_of_a_call_stay_above_it_and_behind_the_menu() {
        let theme = Theme::default();
        let id = crate::machine::HERE.on(PaneId(1));
        let said = |text: &str| Said {
            text: text.to_owned(),
            ..Said::default()
        };
        let at = |x, y, h| Rect { x, y, w: 40.0, h };
        let mut before = None;
        let mut stands = |argument, word, menu| {
            let part = Part::Call {
                form: "add(a, b)".to_owned(),
                about: vec![said("The first."), said("")],
                argument: Some((argument, 4..5)),
                nth: 1,
                of: 1,
            };
            let shown = Shown::new(card(1, vec![part]), before.take());
            shown.view(id, word, menu, (800.0, 600.0), None, &theme);
            let stand = shown.stand.get().unwrap();
            before = Some(shown);
            stand
        };
        let word = at(100.0, 300.0, 20.0);
        let first = stands(0, word, None);
        assert!(matches!(first, Stand::Above { bottom: 297.0, .. }));
        // The other argument needs less room, and the menu is below.
        assert_eq!(stands(1, word, Some(at(120.0, 320.0, 200.0))), first);
        let menu = Some(at(120.0, 100.0, 200.0));
        let behind = stands(1, word, menu);
        assert!(matches!(behind, Stand::Above { bottom: 97.0, .. }));
        assert_eq!(stands(1, word, None), behind);
        // It is narrow, so it stays at its function on the right too.
        let right = stands(0, at(500.0, 300.0, 20.0), None);
        assert!(matches!(right, Stand::Above { x, .. } if x > 450.0));
        // The first line of a file.
        let top = stands(0, at(100.0, 30.0, 20.0), None);
        assert!(matches!(top, Stand::Below { top: 53.0, .. }));
    }
}
