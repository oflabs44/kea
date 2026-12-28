//! The colours of a preview, by the same table of the theme as in the editor.

use kea_client::Colours;
use kea_client::theme::{YELLOW, mix};
use kea_term::{Rgb, Underline};
use rune::Span;

use crate::draw::rgb;
use crate::editor::look::{Look, readable};
use crate::theme::Theme;

/// A part of a line, in bytes, with a colour behind it.
pub type Mark = (usize, usize, Rgb);

pub struct Painted<'a> {
    colours: Option<&'a Colours>,
    looks: Vec<Look>,
    theme: &'a Theme,
}

impl<'a> Painted<'a> {
    pub fn new(colours: Option<&'a Colours>, theme: &'a Theme) -> Painted<'a> {
        let highlights = colours.map_or(&[][..], |colours| &colours.highlights);
        let looks = highlights.iter().map(|one| Look::named(one, theme));
        Painted {
            colours,
            looks: looks.collect(),
            theme,
        }
    }

    /// Those of a line, and what is behind its words, because Rune would make that round. `found`: the letters that
    /// matched, in characters. They have a mark behind them.
    pub fn spans(
        &self,
        row: usize,
        line: &str,
        is_chosen: bool,
        found: &[(usize, usize)],
    ) -> (Vec<Span>, Vec<Mark>) {
        let theme = self.theme;
        let mut looks = vec![Look::default(); line.chars().count()];
        let marks = self.colours.map_or(&[][..], |colours| &colours.marks);
        for (_, from, to, highlight) in marks.iter().filter(|mark| mark.0 as usize == row) {
            let to = looks.len().min(*to as usize);
            let from = to.min(*from as usize);
            if let Some(look) = self.looks.get(*highlight as usize) {
                looks[from..to]
                    .iter_mut()
                    .for_each(|below| *below = look.over(*below));
            }
        }
        // As a search in the editor. A colour of their own would be one more among those of the code.
        let mut search = Look::of_group("Search", theme);
        let chosen = theme.grounds.floats.chosen.over(theme.floats);
        if is_chosen {
            // On the ground of the row, else one hardly sees it there.
            search.background = Some(mix(theme.terminal[YELLOW], chosen, 0.22));
        }
        for (from, to) in found {
            for look in &mut looks[*from..*to] {
                *look = search.over(*look);
            }
        }
        for look in &mut looks {
            let behind = match is_chosen {
                true => chosen,
                false => theme.floats,
            };
            let behind = look.background.unwrap_or(behind);
            look.color = look.color.map(|color| readable(color, behind, theme.ink));
        }
        let mut spans = Vec::new();
        let mut behind = Vec::new();
        let mut at = 0;
        let mut chars = line.chars();
        for same in looks.chunk_by(|one, next| one == next) {
            let end = at
                + chars
                    .by_ref()
                    .take(same.len())
                    .map(char::len_utf8)
                    .sum::<usize>();
            let look = same[0];
            if look != Look::default() {
                let color = rgb(look.color.unwrap_or(theme.ink));
                let span = Span::new(at, end).color(color);
                let span = if look.is_bold() { span.bold() } else { span };
                let span = if look.is_italic() {
                    span.italic()
                } else {
                    span
                };
                let span = match look.underline.under {
                    Underline::None => span,
                    _ => span.underline(color),
                };
                spans.push(span);
                behind.extend(look.background.map(|color| (at, end, color)));
            }
            at = end;
        }
        (spans, behind)
    }
}
