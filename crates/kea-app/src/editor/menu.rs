//! The menu of a completion, at the word that one types, and beside it what is known about the chosen row.
//!
//! The signs of the kinds, and how the list follows the chosen row, are from Kea v1 (`src/pane.rs`, `src/overlays.rs`,
//! see `NOTICE.md`).

use std::cell::Cell;
use std::ops::{Range, RangeInclusive};

use kea_client::PaneId;
use kea_nvim::card::Card;
use kea_nvim::menu::{Menu, Offer};
use rune::text::advance;
use rune::{El, Icon, Span, TextDecoration, Tx, WheelEvent, col, el, icon, rich, row, text};

use super::card::{BESIDE, EDGE, Shown as About};
use crate::draw::{AROUND, floating, rgb};
use crate::files;
use crate::layout::{LINE, Rect};
use crate::machine::On;
use crate::terminal::Shows;
use crate::theme::Theme;
use crate::window::Window;

/// Before the sign, and after the last word.
const PAD: f32 = 8.0;
const SIGN: f32 = 16.0;
/// Between the sign and the text.
const GAP: f32 = 6.0;
/// At least so much is between the text and where it comes from.
const APART: f32 = 20.0;
const NARROW: f32 = 200.0;
const WIDE: f32 = 460.0;
const BAR: f32 = 3.0;

macro_rules! signs {
    ($($name:ident $path:literal)*) => {
        $(static $name: Icon = Icon::svg(
            concat!("kind-", stringify!($name)),
            concat!(r#"<svg viewBox="0 0 12 12"><path fill="none" stroke="currentColor" d=""#, $path, r#""/></svg>"#),
        );)*
    };
}

signs! {
    CUBE "M6 1.25l4.25 2.25v5L6 10.75 1.75 8.5v-5zM1.75 3.5 6 5.75l4.25-2.25M6 5.75v5"
    VARIABLE "M3.5 2H2v8h1.5M8.5 2H10v8H8.5M4.75 4.75l2.5 2.5M7.25 4.75l-2.5 2.5"
    FIELD "M6 1.5 10.5 6 6 10.5 1.5 6z"
    TYPE "M1.75 2h8.5v8h-8.5zM1.75 5h8.5"
    ENUM "M2 3h1M5 3h5M2 6h1M5 6h5M2 9h1M5 9h5"
    CONSTANT "M1.75 2h8.5v8h-8.5zM4 5h4M4 7h4"
    MODULE "M4.5 1.5h-1L3 2v3L2 6l1 1v3l.5.5h1M7.5 1.5h1L9 2v3l1 1-1 1v3l-.5.5h-1"
    KEYWORD "M6.5 6a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM6.5 6h4v2M8.5 6v2"
    SNIPPET "M4 3.5 1.5 6 4 8.5M8 3.5 10.5 6 8 8.5M7 2.5l-2 7"
    TEXT "M2 3h8M2 6h8M2 9h5"
    COLOR "M6 1.5c2 2.5 3.25 4 3.25 5.75a3.25 3.25 0 0 1-6.5 0C2.75 5.5 4 4 6 1.5z"
    EVENT "M7 1.25 3 6.5h3l-1 4.25L9 5.5H6z"
    OPERATOR "M6 2v4.5M3.75 4.25h4.5M3.75 9h4.5"
    REFERENCE "M3 9l6-6M4.5 3H9v4.5"
}

/// By the names of the language servers, and the letters of Neovim (`:help complete-items`). A plugin can write a sign of
/// its own before the name. `None`: nobody knows it, and then its word shows.
fn sign(offer: &Offer) -> Option<&'static Icon> {
    Some(match offer.kind.split_whitespace().last().unwrap_or("") {
        "Function" | "Method" | "Constructor" | "Macro" | "f" | "d" => &CUBE,
        "Variable" | "v" => &VARIABLE,
        "Field" | "Property" | "m" => &FIELD,
        "Class" | "Interface" | "Struct" | "TypeParameter" | "t" => &TYPE,
        "Enum" | "EnumMember" => &ENUM,
        "Constant" | "Value" | "Unit" => &CONSTANT,
        "Module" => &MODULE,
        "Keyword" => &KEYWORD,
        "Snippet" => &SNIPPET,
        "Color" => &COLOR,
        "Event" => &EVENT,
        "Operator" => &OPERATOR,
        "Reference" => &REFERENCE,
        "File" => files::sign(&offer.text),
        "Folder" => &files::FOLDER,
        // A word of an open file.
        "Text" | "" => &TEXT,
        _ => return None,
    })
}

/// The menu that is open.
pub struct Shown {
    pub menu: Menu,
    /// The first row that shows, among all of them.
    top: usize,
    /// What the wheel turned, in rows, and no row was whole yet.
    turned: f32,
    about: Option<About>,
    /// The widest one of this word, so that nothing jumps while the list gets shorter.
    width: Cell<f32>,
    /// The menu stays on its side of the line.
    is_below: Cell<Option<bool>>,
}

/// The first row of `count` that show, moved as little as it can so that the chosen one is there.
fn follow(top: usize, chosen: Option<usize>, count: usize, all: usize) -> usize {
    let top = top.min(all.saturating_sub(count));
    match chosen {
        Some(at) if at < top => at,
        Some(at) if at >= top + count => at + 1 - count,
        _ => top,
    }
}

/// Which letters somebody typed: all in one piece, or else each one at its first place after the one before.
fn matched(typed: &str, text: &str) -> Vec<Range<usize>> {
    let same = |a: char, b: char| a.to_lowercase().eq(b.to_lowercase());
    let starts = |rest: &str| {
        let mut rest = rest.chars();
        typed
            .chars()
            .all(|c| rest.next().is_some_and(|own| same(c, own)))
    };
    if let Some((at, _)) = text.char_indices().find(|(at, _)| starts(&text[*at..])) {
        let len = text[at..].chars().take(typed.chars().count());
        let len: usize = len.map(char::len_utf8).sum();
        return std::iter::once(at..at + len).collect();
    }
    let mut letters = text.char_indices();
    let places = typed.chars().map_while(|c| {
        let (at, own) = letters.find(|(_, own)| same(c, *own))?;
        Some(at..at + own.len_utf8())
    });
    places.collect()
}

impl Shown {
    pub fn new(menu: Menu, before: Option<Shown>) -> Shown {
        let same = before.filter(|one| (one.menu.row, one.menu.col) == (menu.row, menu.col));
        let is_other = same
            .as_ref()
            .is_none_or(|one| one.menu.chosen != menu.chosen);
        let about = (!menu.about.is_empty()).then(|| Card {
            // Another row begins at the top again.
            number: (1 << 40) + menu.chosen.unwrap_or(0) as u64,
            is_entered: false,
            rows: (0, 0),
            cols: (0, 0),
            parts: menu.about.clone(),
        });
        let (top, turned, width, is_below) = match same {
            // With another letter, the best ones are at the top again.
            Some(one) if one.menu.typed != menu.typed => (0, 0.0, one.width, one.is_below),
            Some(one) => (one.top, one.turned, one.width, one.is_below),
            None => (0, 0.0, Cell::new(NARROW), Cell::new(None)),
        };
        let mut shown = Shown {
            top,
            turned,
            about: about.map(|card| About::new(card, None)),
            width,
            is_below,
            menu,
        };
        let count = shown.most();
        let chosen = shown.menu.chosen.filter(|_| is_other);
        shown.top = follow(top, chosen, count, shown.menu.all);
        // From the last row one step leads to none, and then other rows are here.
        if !shown.tops().contains(&shown.top) {
            shown.top = shown.menu.before;
        }
        shown
    }

    /// So many rows show, when there is room for them.
    fn most(&self) -> usize {
        match self.menu.most {
            0 => self.menu.rows.len(),
            most => most.min(self.menu.rows.len()),
        }
    }

    /// Each place of the first row for which all others are here.
    fn tops(&self) -> RangeInclusive<usize> {
        let first = self.menu.before;
        first..=first + self.menu.rows.len() - self.most()
    }

    /// `rows`: how far the wheel turned.
    pub fn turn(&mut self, rows: f32) {
        self.turned += rows;
        let whole = self.turned.trunc();
        self.turned -= whole;
        let (first, last) = self.tops().into_inner();
        let top = self.top.saturating_add_signed(whole as isize);
        self.top = top.clamp(first, last);
    }

    /// `word`: the place of the row that one types in, from the begin of the word on.
    pub fn view(
        &self,
        id: On<PaneId>,
        word: Rect,
        window: (f32, f32),
        shows: &Shows,
    ) -> (Rect, Vec<El>) {
        let theme = shows.theme;
        let height = shows.cell.1.round();
        let below = window.1 - EDGE - (word.y + word.h + BESIDE) - 2.0 * LINE;
        let above = word.y - BESIDE - EDGE - 2.0 * LINE;
        let wants = self.most() as f32 * height;
        let is_below = (self.is_below.get()).unwrap_or(wants <= below || below >= above);
        self.is_below.set(Some(is_below));
        let room = if is_below { below } else { above };
        let count = ((room / height) as usize).clamp(1, self.most());
        // With less room than usual, the chosen one is still there.
        let chosen = self.menu.chosen.filter(|_| count < self.most());
        let top = follow(self.top, chosen, count, self.menu.all).max(self.menu.before);
        let rows = self.menu.rows.iter().enumerate();
        let rows = rows.skip(top - self.menu.before).take(count);

        let around = 2.0 * PAD + SIGN + GAP;
        let widths = self.menu.rows.iter().map(|offer| {
            let from = advance(from(offer), theme.font);
            let apart = if from > 0.0 { APART } else { 0.0 };
            around + advance(&offer.text, theme.text) + apart + from
        });
        let most = WIDE.min(window.0 - 2.0 * EDGE);
        let width = widths.fold(self.width.get(), f32::max).min(most).ceil();
        self.width.set(width);
        let size = (width + 2.0 * LINE, count as f32 * height + 2.0 * LINE);
        let place = Rect {
            x: (word.x - PAD - SIGN - GAP - LINE)
                .min(window.0 - EDGE - size.0)
                .max(EDGE)
                .round(),
            y: match is_below {
                true => (word.y + word.h + BESIDE).round(),
                false => (word.y - BESIDE - size.1).round(),
            },
            w: size.0,
            h: size.1,
        };

        let list = col().role("listbox").label("What fits here").w(width);
        let list =
            list.children(rows.map(|(at, offer)| {
                self.row(id, self.menu.before + at, offer, (width, height), theme)
            }));
        let bar = (self.menu.all > count).then(|| {
            let tall = count as f32 * height;
            let part = (tall * count as f32 / self.menu.all as f32).max(16.0);
            let y = (tall - part) * top as f32 / (self.menu.all - count) as f32;
            let bar = el().absolute(width - BAR - 1.0, y).size(BAR, part);
            bar.fill(rgb(theme.quiet).alpha(0.5)).inert()
        });
        let card = el()
            .key("menu")
            .absolute(place.x, place.y)
            .size(place.w, place.h)
            .padding(LINE)
            .on_press(|_: &mut Window, _: &mut Tx| {})
            .on_wheel(move |s: &mut Window, event: WheelEvent, _: &mut Tx| {
                let ticks = event.ticks.filter(|_| !event.precise);
                s.turn_menu(id, -ticks.unwrap_or(event.dy / height));
                true
            })
            .child(
                el().size(width, size.1 - 2.0 * LINE)
                    .child(list)
                    .children(bar),
            );
        let mut views = vec![floating(card, AROUND, theme)];
        let about = self.about.as_ref();
        views.extend(about.and_then(|about| about.beside(id, place, is_below, window, theme)));
        (place, views)
    }

    fn row(
        &self,
        id: On<PaneId>,
        at: usize,
        offer: &Offer,
        (width, height): (f32, f32),
        theme: &Theme,
    ) -> El {
        let is_chosen = self.menu.chosen == Some(at);
        let quiet = rgb(theme.quiet);
        let ink = if offer.is_old { quiet } else { rgb(theme.ink) };
        let says = &offer.text;
        let mut spans = vec![Span::new(0, says.len()).color(ink)];
        let marks = matched(&self.menu.typed, says).into_iter();
        spans.extend(marks.map(|at| Span::new(at.start, at.end).color(rgb(theme.active)).bold()));
        let mut name = rich(says.clone(), spans).font(theme.text);
        if offer.is_old {
            name = name.text_decoration(TextDecoration::strikethrough(0..says.len()).color(quiet));
        }
        let label = [&says[..], &offer.kind, &offer.from];
        let label = label.into_iter().filter(|part| !part.is_empty());
        let label = label.collect::<Vec<_>>().join(", ") + if offer.is_old { ", old" } else { "" };
        let sign = el().size(SIGN, SIGN).center();
        let sign = sign.children(self::sign(offer).map(|sign| icon(sign, 14.0).color(quiet)));
        // The name is what one looks for, so the rest gets what it leaves.
        let room = width - 2.0 * PAD - SIGN - GAP;
        let left = room - advance(says, theme.text) - APART;
        let from = from(offer);
        let from = (left >= 24.0 && !from.is_empty()).then(|| {
            let from = text(from.to_owned()).font(theme.font).color(quiet);
            from.max_w(left).truncate()
        });
        let text = says.clone();
        let line = row()
            .key(format!("offer-{at}"))
            .role("option")
            .label(label)
            .size(width, height)
            .px(PAD)
            .gap(GAP)
            .items_center()
            .focusable(false)
            .on_press(move |s: &mut Window, tx: &mut Tx| s.choose_row(id, at, text.clone(), tx));
        let line = match is_chosen {
            true => line.fill(rgb(theme.selected)),
            false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
        };
        line.child(sign)
            .child(name.grow(1.0).min_w(0.0).truncate())
            .children(from)
    }
}

/// Its type or where it comes from, or else a kind that has no sign.
fn from(offer: &Offer) -> &str {
    match &offer.from[..] {
        "" if sign(offer).is_none() => &offer.kind,
        // Neovim gives a word of another file with the whole path.
        path if path.starts_with('/') && offer.kind.is_empty() => {
            path.rsplit('/').next().unwrap_or(path)
        }
        from => from,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_marks_what_one_typed_in_one_piece_or_letter_by_letter() {
        let marks = |typed, text: &'static str| -> Vec<_> {
            let places = matched(typed, text).into_iter();
            places.map(|at| (at.start, &text[at])).collect()
        };
        assert_eq!(marks("for", "onFormdata"), [(2, "For")]);
        assert_eq!(marks("fp", "formatPrice"), [(0, "f"), (6, "P")]);
        assert_eq!(marks("ü", "aÜb"), [(1, "Ü")]);
    }

    /// 100 rows, of which 10 show.
    fn shown(chosen: Option<usize>, typed: &str, before: Option<Shown>) -> Shown {
        let from = chosen.unwrap_or(0).saturating_sub(25).min(50);
        let offer = |at: usize| Offer {
            text: at.to_string(),
            kind: String::new(),
            from: String::new(),
            is_old: false,
        };
        let menu = Menu {
            row: 1,
            col: 1,
            all: 100,
            before: from,
            chosen,
            rows: (from..from + 50).map(offer).collect(),
            typed: typed.to_owned(),
            most: 10,
            about: Vec::new(),
        };
        Shown::new(menu, before)
    }

    #[test]
    fn the_list_follows_the_chosen_row_and_begins_again_with_a_letter() {
        let mut list = shown(Some(3), "a", None);
        assert_eq!(list.top, 0);
        list = shown(Some(12), "a", Some(list));
        assert_eq!(list.top, 3);
        list = shown(Some(99), "a", Some(list));
        assert_eq!(list.top, 90);
        list = shown(None, "a", Some(list));
        assert_eq!(list.top, 0);
        list.turn(4.5);
        list = shown(None, "a", Some(list));
        assert_eq!(list.top, 4);
        assert_eq!(shown(None, "ab", Some(list)).top, 0);
    }
}
