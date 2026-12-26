//! How each part of a view looks: as everything else in Kea. A view chooses no size, no distance, and no colour of its
//! own, only what something means.

use kea_client::PaneId;
use rune::{Cursor, El, Tx, col, el, row, spacer, text};

use crate::button::{Is, Rank, button};
use crate::draw::rgb;
use crate::editor::look::Mark;
use crate::layout::{EDGE, LINE, ROW, STEP};
use crate::machine::On;
use crate::tasks::ground;
use crate::theme::Theme;
use crate::view::parts::{Color, Part, line, said};
use crate::window::Window;

/// Above and below what is not a row of one line.
const ABOVE: f32 = 6.0;

pub struct Drawing<'a> {
    pub pane: On<PaneId>,
    /// The spot that the keys are on. `None`: they go to another pane.
    pub at: Option<usize>,
    pub theme: &'a Theme,
    /// How many spots it drew already.
    pub count: usize,
}

pub fn key_of(pane: On<PaneId>, spot: usize) -> String {
    format!("view-{}-{}-{spot}", pane.machine.0, pane.id.0)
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
        el().w_full().h(LINE).fill(rgb(self.theme.line))
    }

    fn part(&mut self, part: &Part) -> El {
        let theme = self.theme;
        match part {
            Part::Section { title, children } => {
                let name = text(title.clone()).font(theme.medium);
                let name = name.color(rgb(theme.ink)).min_w(0.0).truncate();
                let head = row().w_full().h(ROW).px(EDGE).items_center();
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
                press, children, ..
            } => {
                let (pane, nth) = (self.pane, self.count);
                self.count += 1;
                let cells: Vec<_> = children.iter().map(line).collect();
                let line = row().w_full().h(ROW).px(EDGE).gap(STEP).items_center();
                let line = ground(line, self.at == Some(nth), theme)
                    .key(key_of(pane, nth))
                    .role("option")
                    .label(cells.join(" "))
                    .children(self.cells(children))
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.press_view(pane, nth, tx));
                match press {
                    Some(_) => line.cursor(Cursor::Pointer),
                    None => line,
                }
            }
            Part::Row { children } => {
                let line = row().w_full().min_h(ROW).px(EDGE).py(ABOVE).gap(STEP);
                // In a narrow pane, what has no room goes on below, and what is at the right end stays together.
                let line = line.items_center().flex_wrap();
                let mut cells = self.cells(children);
                let space = |part: &Part| matches!(part, Part::Space {});
                let end = children.iter().position(space).map(|nth| {
                    let end = row().min_w(0.0).gap(STEP).items_center().flex_wrap();
                    end.children(cells.split_off(nth + 1))
                });
                line.children(cells).children(end)
            }
            Part::Button { .. } => {
                let line = row().w_full().px(EDGE).py(ABOVE);
                line.children(self.cells(std::slice::from_ref(part)))
            }
            Part::Text { .. } | Part::Words { .. } | Part::Space {} => {
                let says = self.text(part).wrap().w_full();
                col().w_full().px(EDGE).py(ABOVE).child(says)
            }
        }
    }

    /// The longest text gives way when there is too little room, and only that one: a number that is cut tells nothing.
    fn cells(&mut self, children: &[Part]) -> Vec<El> {
        let is_text = |part: &Part| matches!(part, Part::Words { .. } | Part::Text { .. });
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
            Part::Space {} => spacer(),
            Part::Button {
                press: _,
                main,
                children,
                ..
            } => {
                let (pane, nth) = (self.pane, self.count);
                self.count += 1;
                let rank = if *main { Rank::Main } else { Rank::Other };
                let is = match self.at == Some(nth) {
                    true => Is::Chosen,
                    false => Is::Ready,
                };
                button(&said(children), rank, is, self.theme)
                    .key(key_of(pane, nth))
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.press_view(pane, nth, tx))
            }
            _ if Some(nth) == longest => self.text(part).min_w(0.0).truncate(),
            _ => self.text(part).nowrap(),
        };
        children.iter().enumerate().map(cell).collect()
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
