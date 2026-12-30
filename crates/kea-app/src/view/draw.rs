//! Draws the parts of a view. Kea's own ones look as everything else in Kea: with them, a view says only what something
//! means. Those of Rune look as the view says (`look.rs`).

use rune::{
    Anim, Cursor, Drag, El, Key, KeyEvent, Phase, ScrollSpec, TextEdit, Transition, Tx, auto_grow,
    col, el, memo, row, spacer, text, text_input,
};
use serde_json::{Value, json};
use std::rc::Rc;

use crate::button::{Is, Rank, button};
use crate::draw::rgb;
use crate::editor::look::Mark;
use crate::editor::page;
use crate::ground;
use crate::layout::{EDGE, LINE, ROW, STEP, round};
use crate::leader::Leader;
use crate::machine::On;
use crate::theme::Theme;
use crate::view::Where;
use crate::view::Widths;
use crate::view::diff::Diff;
use crate::view::hover::Over;
use crate::view::look::{With, look};
use crate::view::parts::{Color, Event, Own, Part, line, said, spots};
use crate::view::picture::Pictures;
use crate::window::{Hears, Window};

/// A text area is so many lines high at least, and at most. Then it scrolls.
const LINES: (f32, f32) = (3.0, 12.0);
/// Above and below what is not a row of one line.
const ABOVE: f32 = 6.0;
/// Around what the keys are on, where it has a look of its own.
const CHOSEN: f32 = 2.0;

pub struct Drawing<'a> {
    pub pane: On<Where>,
    /// The spot that the keys are on. `None`: they go to another pane.
    pub at: Option<usize>,
    pub theme: &'a Theme,
    pub pictures: &'a Pictures,
    /// The field that somebody writes in now, and what is in it.
    pub typing: Option<(&'a str, &'a TextEdit)>,
    pub widths: &'a Rc<Widths>,
    /// How many spots it drew already.
    pub count: usize,
    /// From the sides to the words of Kea's parts.
    pub sides: f32,
    /// Draws the diff, whose lines belong to the state of the window. The number: of its first spot.
    pub diffs: &'a dyn Fn(&Diff, &Drawing, usize) -> El,
}

/// Of the field that somebody writes in.
pub fn key_of_typed(pane: On<Where>) -> String {
    format!("{}-typed", super::key(pane))
}

/// Of an element. `id`: the names that the view gave to it and to what is around it.
pub fn key_of(pane: On<Where>, spot: usize, id: Option<&str>) -> String {
    let own = super::key(pane);
    match id {
        Some(id) => format!("{own}{id}"),
        None => format!("{own}-{spot}"),
    }
}

fn has_rows(part: &Part) -> bool {
    !matches!(part, Part::List { children } if children.is_empty())
}

impl Drawing<'_> {
    pub fn all(&mut self, parts: &[Part]) -> Vec<El> {
        let is_section = |part: &Part| matches!(part, Part::Section { .. });
        let mut all = Vec::new();
        for (nth, part) in parts.iter().enumerate() {
            // The title of the pane has one, and so has the end of each section.
            if is_section(part) && nth > 0 && !is_section(&parts[nth - 1]) {
                all.push(self.line());
            }
            all.push(self.part(part));
        }
        all
    }

    fn line(&self) -> El {
        ground::across(self.theme)
    }

    fn part(&mut self, part: &Part) -> El {
        let theme = self.theme;
        match part {
            Part::Section { title, children } => {
                let name = text(title.clone()).font(theme.medium);
                let name = name.color(rgb(theme.ink)).min_w(0.0).truncate();
                let head = row().w_full().h(ROW).px(self.sides).items_center();
                let head = head.fill(rgb(theme.surface)).child(name);
                let head = col().w_full().child(head).child(self.line());
                // With nothing in it, the line of its name is that of its end too.
                let end = children.iter().any(has_rows).then(|| self.line());
                let rows = col().w_full().children(self.all(children)).children(end);
                col()
                    .w_full()
                    .role("group")
                    .label(title.clone())
                    .child(head.sticky_top(0.0))
                    .child(rows)
            }
            Part::List { children } => col().w_full().role("listbox").children(self.all(children)),
            Part::Item {
                id,
                press,
                children,
            } => {
                let (pane, nth) = (self.pane, self.count);
                self.count += 1;
                let cells: Vec<_> = children.iter().map(line).collect();
                let line = row()
                    .w_full()
                    .h(ROW)
                    .px(self.sides)
                    .gap(STEP)
                    .items_center();
                let line = ground::line(
                    line.focusable(false).press_on_down(),
                    self.at == Some(nth),
                    theme,
                )
                .key(key_of(pane, nth, id.as_deref()))
                .role("option")
                .label(cells.join(" "))
                .children(self.cells(children))
                .on_press(move |s: &mut Window, tx: &mut Tx| s.click_view(pane, nth, tx));
                match press {
                    Some(_) => line.cursor(Cursor::Pointer),
                    None => line,
                }
            }
            Part::Row { children } => {
                let line = row().w_full().min_h(ROW).px(self.sides).py(ABOVE).gap(STEP);
                // In a narrow pane, what has no room goes on below, and what is at the right end stays together.
                let line = line.items_center().flex_wrap();
                let mut cells = self.cells(children);
                let space = |part: &Part| matches!(part, Part::Space);
                let end = children.iter().position(space).map(|nth| {
                    let end = row().min_w(0.0).gap(STEP).items_center().flex_wrap();
                    end.children(cells.split_off(nth + 1))
                });
                line.children(cells).children(end)
            }
            Part::Markdown { .. } => {
                let says = self.inside(part);
                col().w_full().px(self.sides).py(ABOVE).child(says)
            }
            Part::Button { .. } | Part::Field { .. } => {
                let line = row().w_full().px(self.sides).py(ABOVE);
                line.children(self.cells(std::slice::from_ref(part)))
            }
            Part::Own(own) => self.own(own),
            Part::Diff(diff) => {
                let first = self.count;
                self.count += spots(std::slice::from_ref(part)).len();
                (self.diffs)(diff, self, first)
            }
            // The diff draws them.
            Part::Under(_) => el(),
            Part::Text { .. } | Part::Words(_) | Part::Space => {
                let says = self.text(part).wrap().w_full();
                col().w_full().px(self.sides).py(ABOVE).child(says)
            }
        }
    }

    /// The longest text gives way when there is too little room, and only that one: a number that is cut tells nothing.
    fn cells(&mut self, children: &[Part]) -> Vec<El> {
        let is_text = |part: &Part| matches!(part, Part::Words(_) | Part::Text { .. });
        let lengths = children
            .iter()
            .enumerate()
            .filter(|(_, part)| is_text(part));
        // The first one, when two are as long.
        let longest = lengths
            .rev()
            .max_by_key(|(_, part)| line(part).chars().count());
        let longest = longest.map(|(nth, _)| nth);
        let cell = |(nth, part): (usize, &Part)| match part {
            Part::Words(_) | Part::Text { .. } => match Some(nth) == longest {
                true => self.text(part).min_w(0.0).truncate(),
                false => self.text(part).nowrap(),
            },
            _ => self.inside(part),
        };
        children.iter().enumerate().map(cell).collect()
    }

    /// A part with no distance around it.
    fn inside(&mut self, part: &Part) -> El {
        match part {
            Part::Words(_) | Part::Text { .. } => self.text(part),
            Part::Space => spacer(),
            Part::Markdown { name, source } => self.markdown(name, source),
            Part::Button {
                id,
                press: _,
                main,
                children,
            } => {
                let (pane, nth) = (self.pane, self.count);
                self.count += 1;
                let rank = if *main { Rank::Main } else { Rank::Other };
                let is = match self.at == Some(nth) {
                    true => Is::Chosen,
                    false => Is::Ready,
                };
                button(&said(children), rank, is, self.theme)
                    .key(key_of(pane, nth, id.as_deref()))
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click_view(pane, nth, tx))
            }
            Part::Field {
                id,
                name,
                placeholder,
                plain,
                lines,
                enter,
                text,
                auto_focus: _,
            } => {
                let nth = self.count;
                self.count += 1;
                let key = key_of(self.pane, nth, id.as_deref());
                let typing = self.typing.filter(|(own, _)| own == name);
                // Also after a click, which shows no mark.
                let is_chosen = self.at == Some(nth) || typing.is_some();
                let field = match typing {
                    Some((_, typed)) => self.typed(name, typed, placeholder, *lines, *enter),
                    None => self.rests(text, placeholder, *lines),
                };
                self.frame(field, *plain, *lines, is_chosen, nth)
                    .key(key)
                    .label(name.clone())
            }
            _ => self.part(part),
        }
    }

    /// As wide as it gets. The first draw only finds that out, and the next one has the text.
    fn markdown(&self, name: &str, source: &str) -> El {
        let key = format!("{}{name}-markdown", super::key(self.pane));
        let width = self.widths.of.borrow().get(&key).copied();
        let page = width.map(|width| {
            let font = (self.theme.font.size.to_bits(), self.theme.font.family);
            let version = (source, width.to_bits(), font, &self.theme.colours);
            memo(format!("{key}-page"), version, || {
                page::part(source, width, self.theme)
            })
        });
        let (widths, own) = (self.widths.clone(), key.clone());
        col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .on_layout_any(move |[_, _, width, _], tx: &mut Tx| {
                let width = width.floor();
                if width > 0.0 && widths.of.borrow_mut().insert(own.clone(), width) != Some(width) {
                    widths.changes.set(widths.changes.get() + 1);
                } else {
                    tx.live_only();
                }
            })
            .children(page)
    }

    fn frame(&self, field: El, is_plain: bool, lines: bool, is_chosen: bool, nth: usize) -> El {
        let pane = self.pane;
        let line = match is_chosen {
            true => rgb(self.theme.active),
            false => ground::hair(self.theme),
        };
        let frame = row().items_center().w_full().min_w(0.0).focusable(false);
        let frame = match is_plain {
            true => frame,
            // Half of what a row of one line has around its words.
            false if lines => frame
                .py(STEP)
                .px(EDGE - LINE)
                .radius(round::CONTROL)
                .border(LINE, line),
            false => frame
                .h(ROW)
                .px(EDGE - LINE)
                .radius(round::CONTROL)
                .border(LINE, line),
        };
        frame
            .cursor(Cursor::Text)
            .on_press(move |s: &mut Window, tx: &mut Tx| s.click_view(pane, nth, tx))
            .child(field)
    }

    /// Nobody writes in it.
    fn rests(&self, says: &str, placeholder: &str, lines: bool) -> El {
        let (says, color) = match says.is_empty() {
            true => (placeholder, self.theme.quiet),
            false => (says, self.theme.ink),
        };
        let says = text(says.to_owned())
            .font(self.theme.font)
            .color(rgb(color));
        if !lines {
            return says.w_full().min_w(0.0).truncate();
        }
        // As high as while one writes in it.
        let line = self.theme.font.line_px();
        col()
            .w_full()
            .min_w(0.0)
            .min_h(LINES.0 * line)
            .max_h(LINES.1 * line)
            .scroll(ScrollSpec::default())
            .child(says.w_full().wrap_anywhere())
    }

    fn typed(
        &self,
        name: &str,
        typed: &TextEdit,
        placeholder: &str,
        lines: bool,
        enter: Option<u64>,
    ) -> El {
        let (pane, theme) = (self.pane, self.theme);
        let own = name.to_owned();
        let field = text_input(typed, theme.font)
            .key(key_of_typed(pane))
            .label(name.to_owned());
        let field = match lines {
            true => field
                .return_inserts_newline(true)
                .max_len(super::MOST_WRITTEN),
            false => field.single_line().max_len(super::MOST_TYPED),
        };
        let field = field
            .w_full()
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink))
            .caret_blink(false)
            .selection_color(rgb(theme.selection))
            .placeholder(placeholder.to_owned(), rgb(theme.quiet))
            .no_focus_ring()
            .on_edit_opt(rune::edit_access_opt(move |s: &mut Window| {
                s.field_of_view(pane, &own)
            }))
            .on_input_key(|s: &mut Window, event: &KeyEvent, _| {
                let is_escape = event.key == Key::Escape;
                if is_escape {
                    s.hear(Hears::Leader(Leader::Ended));
                }
                is_escape
            })
            .on_submit(move |s: &mut Window, tx: &mut Tx| match enter {
                // One can write the next one at once.
                Some(at) => s.view_event(pane, at, Value::Null, true, tx),
                None => s.hear(Hears::Leader(Leader::Ended)),
            });
        match lines {
            true => auto_grow(field, LINES.0 as usize, LINES.1 as usize),
            false => field,
        }
    }

    fn own(&mut self, own: &Own) -> El {
        // The engine read it once already, so there is no fault.
        let with = With {
            theme: self.theme,
            pictures: self.pictures,
        };
        let Ok(mut e) = look(own, &with) else {
            return el();
        };
        let pane = self.pane;
        if let Some(id) = &own.id {
            e = e.key(key_of(pane, 0, Some(id)));
        }
        if own.press().is_some() {
            let nth = self.count;
            self.count += 1;
            e = e.key(key_of(pane, nth, own.id.as_deref()));
            e = e.role("button").focusable(false);
            if !own.props.contains_key("cursor") {
                e = e.cursor(Cursor::Pointer);
            }
            if self.at == Some(nth) {
                e = e.outline(CHOSEN, -CHOSEN, rgb(self.theme.active));
            }
            e = e.on_press(move |s: &mut Window, tx: &mut Tx| s.click_view(pane, nth, tx));
        }
        for &(event, at) in &own.events {
            let does = move |s: &mut Window, arg: Value, may: bool, tx: &mut Tx| {
                // The mouse can pass over a pane that has no keys.
                if may {
                    s.click_place(pane, tx);
                }
                s.view_event(pane, at, arg, may, tx);
            };
            e = match event {
                // Also where the keys are, so it goes by the spot.
                Event::Press => e,
                Event::MiddlePress => e.on_middle_press(move |s: &mut Window, tx: &mut Tx| {
                    does(s, Value::Null, true, tx);
                }),
                Event::Hover => {
                    let id = own.id.clone();
                    e.on_hover_change(move |s: &mut Window, is_on: bool, tx: &mut Tx| {
                        s.hover_view(
                            pane,
                            Over {
                                id: id.clone(),
                                at,
                                is_on,
                            },
                            tx,
                        );
                    })
                }
                Event::Drag => e.on_drag(move |s: &mut Window, drag: &mut Drag, tx: &mut Tx| {
                    does(s, dragged(drag), true, tx);
                }),
                Event::Link => e.on_link(move |s: &mut Window, href: &str, tx: &mut Tx| {
                    does(s, json!(href), true, tx);
                }),
            };
        }
        if own.kind.is_text() {
            return match own.hears(Event::Link) {
                Some(_) => e,
                None => e.on_link(|s: &mut Window, href: &str, tx: &mut Tx| s.open_link(href, tx)),
            };
        }
        let is_moving = own.moves();
        // In a design of the view, the words of a part begin nearer to its side.
        let sides = std::mem::replace(&mut self.sides, EDGE);
        let children = own.children.iter().map(|part| {
            let child = self.inside(part);
            match part {
                // Else each one that comes or goes later fades, as Rune does it when nobody says how.
                Part::Own(part) if part.moves() => child,
                _ if is_moving => still(child),
                _ => child,
            }
        });
        let children: Vec<_> = children.collect();
        self.sides = sides;
        e.children(children)
    }

    fn text(&self, part: &Part) -> El {
        let theme = self.theme;
        let (color, strong) = match part {
            Part::Text { color, strong, .. } => (*color, *strong),
            _ => (Color::Ink, false),
        };
        let color = match color {
            Color::Ink => theme.ink,
            Color::Quiet => theme.quiet,
            Color::Active => theme.active,
            Color::Done => theme.done,
            Color::Warning => Mark::Warning.color(theme),
            Color::Failed => theme.failed,
        };
        let font = if strong { theme.medium } else { theme.font };
        text(line(part)).font(font).color(rgb(color))
    }
}

/// It is there at once, and gone at once.
fn still(e: El) -> El {
    let e = e.instant_changes().transition(Transition::identity());
    e.transition_motion(Anim::INSTANT, Anim::INSTANT)
}

/// `x` and `y`: in the element. `dx` and `dy`: since it began. All in points.
fn dragged(drag: &Drag) -> Value {
    let phase = match drag.phase {
        Phase::Down => "down",
        Phase::Move => "move",
        Phase::Up => "up",
    };
    let Drag {
        x, y, w, h, dx, dy, ..
    } = drag;
    json!({ "phase": phase, "x": x, "y": y, "w": w, "h": h, "dx": dx, "dy": dy })
}
