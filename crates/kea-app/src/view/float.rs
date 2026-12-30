//! A menu or a card of a view, at the part that opened it. The window keeps which one is open, so it opens and closes at
//! once, and the view needs no variable for it. Rune finds the place: below the part, or above it at the lower edge.

use kea_client::PAGE_ICONS;
use rune::{
    Align, El, Icon, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, memo, row, text_input,
};

use super::draw::{Drawing, key_of};
use super::parts::{Does, Float, Is, any, fields_for_keys, first_ticked, float, matching, spots};
use super::{Event, Layer, Mark, View, Where, hovered, key};
use crate::agent;
use crate::draw::{floating, rgb};
use crate::ground;
use crate::keys::key as key_from;
use crate::layout::{INNER, LINE, ROW};
use crate::leader::Leader;
use crate::machine::On;
use crate::panel::score;
use crate::plugin_page;
use crate::shortcuts::InList;
use crate::theme::Theme;
use crate::window::{Hears, Window};

/// In points. In a narrower pane it has what is there.
const MENU: f32 = 260.0;
const CARD: f32 = 380.0;
/// Between it and the part that it stands at.
const BESIDE: f32 = 4.0;
/// Above the first row and below the last one.
const ABOVE: f32 = 6.0;

pub struct Open {
    /// As it shows: of a menu with a filter, only the items that match.
    pub float: Float,
    /// The part that it stands at: its spot, and its own key.
    opener: (usize, Option<String>),
    /// Where the keys were, and whether one saw it. They go back there.
    before: ((usize, Option<String>), Mark),
    /// Of a menu with a filter.
    typed: Option<TextEdit>,
}

impl Open {
    pub fn has_filter(&self) -> bool {
        self.typed.is_some()
    }

    /// Whether a choice in it is the end of it.
    pub fn ends(&self) -> bool {
        matches!(self.float.is, Is::Menu { many: false, .. })
    }

    pub fn opener(&self) -> usize {
        self.opener.0
    }

    /// What is in the filter, for who reads the view.
    pub fn filter(&self) -> Option<&str> {
        self.typed.as_ref().map(|typed| &typed.text[..])
    }
}

/// The names of the signs that an item can have.
pub fn signs() -> Vec<&'static str> {
    PAGE_ICONS.into_iter().chain(["agent", "plus"]).collect()
}

pub fn sign(name: &str) -> Option<&'static Icon> {
    match name {
        "agent" => Some(&agent::AGENT),
        "plus" => Some(&agent::PLUS),
        _ => PAGE_ICONS.contains(&name).then(|| plugin_page::sign(name)),
    }
}

/// The items that have the letters of each word in this order. They stay in the order of the view, so that nothing jumps.
fn filtered(all: &Float, typed: &str) -> Float {
    let lower = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let words: Vec<_> = typed.split_whitespace().map(lower).collect();
    let fits = |says: &str| {
        let says = lower(says);
        words.iter().all(|word| score(word, &says).is_some())
    };
    Float {
        children: matching(&all.children, &fits),
        ..all.clone()
    }
}

impl View {
    /// `nth`: the spot of the part that opens it.
    fn open(&mut self, name: &str, nth: usize) {
        let Some(float) = float(self.parts(), name).cloned() else {
            return;
        };
        let id = self.spots().get(nth).and_then(|spot| spot.id);
        let opener = (nth, id.map(str::to_owned));
        let before = (self.at.clone(), self.mark);
        let (at, typed) = match &float.is {
            Is::Menu { filter, .. } => {
                self.mark = Mark::Shown;
                let typed = filter.as_ref().map(|_| TextEdit::new(""));
                (first_ticked(&float.children), typed)
            }
            Is::Card => (0, None),
        };
        self.open = Some(Open {
            float,
            opener,
            before,
            typed,
        });
        self.is_turned = true;
        self.choose(at);
    }

    pub fn close(&mut self) {
        if let Some(open) = self.open.take() {
            (self.at, self.mark) = open.before;
            self.is_turned = true;
            self.keep_spot();
        }
    }

    /// The view drew again, or its head is another one. What is open closes when it went, or the part that opened it.
    pub fn keep_open(&mut self) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let name = &open.float.name;
        let spots = self.spots();
        let opens = |nth: &usize| {
            let spot = spots.get(*nth);
            spot.is_some_and(|spot| spot.does == Does::Opens(name))
        };
        let id = open.opener.1.as_deref();
        let same = id.and_then(|id| spots.iter().position(|spot| spot.id == Some(id)));
        let nth = same.filter(opens);
        let nth = nth.or_else(|| Some(open.opener.0).filter(opens));
        let nth = nth.or_else(|| (0..spots.len()).find(opens));
        let opener = nth.map(|nth| (nth, spots[nth].id.map(str::to_owned)));
        let now = float(self.parts(), name);
        match (now, opener) {
            (Some(now), Some(opener)) => {
                open.float = match open.filter() {
                    Some(typed) => filtered(now, typed),
                    None => now.clone(),
                };
                open.opener = opener;
                self.open = Some(open);
            }
            _ => {
                (self.at, self.mark) = open.before;
                self.is_turned = true;
            }
        }
    }

    /// What closes it with a click beside it, and the menu or the card itself. `within`: the key of its pane or page.
    fn float(&self, typing: Option<&str>, within: String, theme: &Theme) -> Option<[El; 2]> {
        let open = self.open.as_ref()?;
        let pane = self.id;
        let (nth, id) = &open.opener;
        let opener = key_of(pane, Layer::View, *nth, id.as_deref());
        let own = format!("{}-float", key(pane));
        let at = (self.mark == Mark::Shown).then_some(self.at.0);
        let is_menu = matches!(open.float.is, Is::Menu { .. });
        let children = &open.float.children;
        let version = (self.version(at, typing, theme), open.filter());
        let rows = memo(format!("{own}-all"), version, || {
            let mut drawing = Drawing {
                sides: INNER,
                ..self.drawing(Layer::Float, at, typing, theme)
            };
            let rows = col().w_full().mount_whole();
            rows.children(match is_menu {
                true => drawing.menu(children),
                false => drawing.all(children),
            })
        });
        let list = col().key(scrolls(pane)).w_full().min_h(0.0).shrink();
        let list = list.py(ABOVE).child(rows).scroll(ScrollSpec::default());
        let field = open.typed.as_ref().zip(match &open.float.is {
            Is::Menu { filter, .. } => filter.as_deref(),
            Is::Card => None,
        });
        let card = col()
            .key(own)
            .role(if is_menu { "menu" } else { "dialog" })
            .label(open.float.name.clone())
            .w(if is_menu { MENU } else { CARD })
            .children(field.map(|(typed, asks)| filter(pane, typed, asks, theme)))
            .child(list);
        let hears = any(children, &|own| own.hears(Event::Hover).is_some());
        let card = if hears { hovered(card, pane) } else { card };
        let card = floating(card, theme)
            .anchored_fit(opener.clone(), Side::Bottom, Align::Start, BESIDE)
            .anchored_in(within);
        let beside = el().absolute(0.0, 0.0).w_full().h_full();
        let beside = beside
            .anchored_backdrop(opener)
            .on_press(move |s: &mut Window, _: &mut Tx| s.close_float(pane));
        Some([beside, card])
    }
}

/// The part of a menu or a card that scrolls.
pub fn scrolls(pane: On<Where>) -> String {
    format!("{}-float-rows", key(pane))
}

/// The field above the items, with the keys of each list of Kea that has one.
fn filter(pane: On<Where>, typed: &TextEdit, asks: &str, theme: &Theme) -> El {
    let field = text_input(typed, theme.font)
        .key(format!("{}-filter", key(pane)))
        .label(asks.to_owned())
        .single_line()
        .max_len(200)
        .w_full()
        .color(rgb(theme.ink))
        .caret_color(rgb(theme.ink))
        .caret_blink(false)
        .selection_color(rgb(theme.selection))
        .placeholder(asks.to_owned(), rgb(theme.quiet))
        .no_focus_ring()
        .on_edit_opt(rune::edit_access_opt(move |s: &mut Window| {
            s.view_mut(pane)?.open.as_mut()?.typed.as_mut()
        }))
        .on_input_change(move |s: &mut Window, tx: &mut Tx| {
            if let Some(view) = s.view_mut(pane) {
                view.keep_open();
                view.is_turned = true;
                view.choose(0);
                tx.scroll_to_y(scrolls(pane), 0.0);
            }
        })
        .on_input_key(move |s: &mut Window, event: &KeyEvent, tx: &mut Tx| {
            let key = key_from(event).filter(|key| key.types().is_none());
            let Some(does) = key.and_then(|key| s.shortcuts.now.in_list(&key)) else {
                return false;
            };
            match (does, does.steps()) {
                (InList::Close, _) => s.close_float(pane),
                (_, Some(by)) => s.step_in_view(pane, by, tx),
                (_, None) => s.take_in_view(pane, tx),
            }
            true
        })
        .on_submit(move |s: &mut Window, tx: &mut Tx| s.take_in_view(pane, tx));
    let line = row().w_full().h(ROW + LINE).px(INNER).items_center();
    ground::edged(line.child(field), [false, false, true, false], theme)
}

impl Window {
    /// `nth`: the spot of the part that opens it.
    pub fn open_float(&mut self, pane: On<Where>, name: &str, nth: usize, tx: &mut Tx) {
        let Some(view) = self.view_mut(pane) else {
            return;
        };
        view.open(name, nth);
        let Some(open) = &mut view.open else { return };
        if let Some(typed) = &mut open.typed {
            typed.focused = true;
            return self.hear(Hears::Filter(pane));
        }
        // The one that asks for the keys, or else the first part when it is a field.
        let wants = fields_for_keys(&open.float.children).first().copied();
        let is_it = |does| matches!(does, Does::Types { name, .. } if Some(name) == wants);
        let spots = spots(&open.float.children);
        let first = matches!(spots.first(), Some(own) if matches!(own.does, Does::Types { .. }));
        let nth = spots.iter().position(|spot| is_it(spot.does));
        if let Some(nth) = nth.or(first.then_some(0)) {
            self.press_spot(pane, nth, tx);
        }
    }

    /// The keys go back to where they were.
    pub fn close_float(&mut self, pane: On<Where>) {
        if let Some(view) = self.view_mut(pane) {
            view.close();
        }
        // The person can be elsewhere by now, such as in the panel.
        if matches!(&self.hears, Hears::Filter(of) | Hears::Field(of, _) if *of == pane) {
            self.hear(Hears::Leader(Leader::Ended));
        }
    }

    /// It is only there where the keys are.
    pub fn keep_float(&mut self) {
        let focus = self.focused_view();
        for view in &mut self.views {
            if focus != Some(view.id) {
                view.close();
            }
        }
        if let Hears::Filter(pane) = self.hears
            && self.view_in(pane).is_none_or(|view| view.open.is_none())
        {
            self.hear(Hears::Leader(Leader::Ended));
        }
    }

    /// Over the panes and the pages.
    pub fn view_float(&self) -> Option<[El; 2]> {
        let pane = self.focused_view()?;
        let typing = match &self.hears {
            Hears::Field(of, name) if *of == pane => Some(&name[..]),
            _ => None,
        };
        let within = match pane.id {
            Where::Pane(id) => format!("pane-{}-{}", pane.machine.0, id.0),
            Where::Page(..) => plugin_page::KEY.to_owned(),
        };
        let theme = self.theme().on(&self.theme().grounds.floats);
        self.view_in(pane)?.float(typing, within, &theme)
    }
}
