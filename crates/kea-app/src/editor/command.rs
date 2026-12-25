//! Neovim's command line as Kea draws it: in the panel, or as a small field in the title of the pane. The keys go to
//! Neovim, so what one sees is what Neovim has, and nothing here runs ahead of it.

use kea_nvim::command::{CommandLine, Kind, Matches, Source};
use kea_term::{Cell, CursorShape, Underline, Width};
use rune::text::advance;
use rune::{El, Shape, el, grid, row, text};

use crate::draw::{self, Cursor, Look, rgb};
use crate::layout::{LINE, TITLE};
use crate::terminal::{Shows, unfinished};
use crate::theme::{ROUND_ROW, Theme};

/// The small field: its height, its width at most, and the room at its sides.
const HEIGHT: f32 = 28.0;
const WIDTH: f32 = 320.0;
const PAD: f32 = 10.0;

/// Whether the panel shows it. The small field is for what one looks for in the text, which the panel would cover.
pub fn is_in_panel(line: &CommandLine) -> bool {
    let has_history = (line.list.as_ref()).is_some_and(|list| list.source == Source::History);
    has_history
        || matches!(
            line.kind,
            Kind::Command | Kind::Expression { in_command: true }
        )
}

/// The rows of the command line, each as wide as `cols` cells, and which one has the cursor. At most `most` of them
/// show: those around the cursor. With one row, the text moves to the side.
pub fn text_of(line: &CommandLine, cols: usize, most: usize, shows: &Shows) -> (El, f32) {
    let theme = shows.theme;
    let (rows, (mut at, mut col)) = match most {
        1 => line.rows(usize::MAX),
        _ => line.rows(cols),
    };
    let first = at.saturating_sub(most - 1);
    at -= first;
    // The sign is quiet: nobody typed it.
    let sign = line.kind.sign().chars().count();
    let left = match most {
        1 => (col + 1).saturating_sub(cols),
        _ => 0,
    };
    col -= left;
    let look = Look {
        font: theme.text,
        cell: shows.cell,
        behind: theme.surface,
        block: theme.block,
    };
    let (w, h) = look.cell;
    let is_lit = shows.is_lit || !shows.has_keys;
    let shown = rows.iter().enumerate().skip(first).take(most);
    let drawn: Vec<_> = shown
        .map(|(row, cells)| {
            let cell = |(nth, text): (usize, &String)| Cell {
                text: text.clone(),
                width: match cells.get(nth + 1) {
                    Some(next) if next.is_empty() => Width::Wide,
                    _ => Width::Narrow,
                },
                color: match row == 0 && nth < sign {
                    true => theme.quiet,
                    false => theme.ink,
                },
                background: theme.surface,
                line_color: None,
                bold: false,
                italic: false,
                faint: false,
                inverse: false,
                invisible: false,
                strikethrough: false,
                underline: Underline::None,
            };
            let mut drawn: Vec<_> = (cells.iter().enumerate().skip(left).take(cols))
                .map(cell)
                .collect();
            let has_cursor = row == first + at;
            if has_cursor && drawn.len() <= col {
                drawn.extend(std::iter::repeat_n(
                    cell((sign, &String::new())),
                    col + 1 - drawn.len(),
                ));
            }
            let cursor = (has_cursor && is_lit).then_some(Cursor {
                col: col as u16,
                shape: match shows.has_keys {
                    true => CursorShape::Bar,
                    false => CursorShape::Hollow,
                },
                color: theme.cursor,
            });
            draw::row(&drawn, cursor, None, &look, Shape::new()).into()
        })
        .collect();
    let height = drawn.len() as f32 * h;
    let mut cells = grid(cols as u16, w, h, drawn).color(rgb(theme.ink));
    let mut composed = None;
    if shows.has_keys {
        cells = cells.grid_caret(col as u16, at as u16).ime_cursor();
        composed = unfinished(shows, look.font, (col as u16, at as u16), (0.0, 0.0));
    }
    let all = el().w(cols as f32 * w).h(height);
    let all = all.child(cells.absolute(0.0, 0.0)).children(composed);
    (all, height)
}

/// The number of matches, for a person.
fn count(Matches { count, has_more }: Matches) -> String {
    match (count, has_more) {
        (0, false) => "No match".to_owned(),
        (1, false) => "1 match".to_owned(),
        (count, false) => format!("{count} matches"),
        (count, true) => format!("{count}+ matches"),
    }
}

/// A small field at the right of the title of a pane, so it covers none of the text. `width`: of the pane. `right`:
/// where what stays free at the right of the title begins.
pub fn small(line: &CommandLine, width: f32, right: f32, shows: &Shows) -> El {
    let theme: &Theme = shows.theme;
    let own = WIDTH.min(width - right - 8.0).max(0.0);
    let (x, width) = (width - right - own, own);
    let room = width - 2.0 * (PAD + LINE);
    // It has its place from the start, so that the text does not move for it.
    let widest = advance("999+ matches", theme.font) + 8.0;
    let says = (line.matches).map(|matches| {
        let color = if matches.count == 0 {
            theme.needs_you
        } else {
            theme.quiet
        };
        text(count(matches)).font(theme.font).color(rgb(color))
    });
    // Without room for both, what one types is more important.
    let has_count = room - widest >= 10.0 * shows.cell.0;
    let room = if has_count { room - widest } else { room };
    let cols = (room / shows.cell.0).floor().max(1.0) as usize;
    let (typed, _) = text_of(line, cols, 1, shows);
    row()
        .key("command")
        .role("search")
        .label(line.whole())
        .absolute(x, ((TITLE - HEIGHT) / 2.0).floor())
        .size(width, HEIGHT)
        .px(PAD)
        .items_center()
        .radius(ROUND_ROW)
        .fill(rgb(theme.surface))
        .border(LINE, rgb(theme.line))
        .clip_x()
        .child(typed)
        .child(el().grow(1.0))
        .children(says.filter(|_| has_count))
}
